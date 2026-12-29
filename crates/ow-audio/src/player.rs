//! WAV audio playback engine and normalized waveform peak generator for
//! History and Meeting audio scrubber UI (`a05` `audio_player.py`).
//!
//! Architecture:
//! - [`AudioPlaybackBackend`] abstracts output streaming so unit tests run
//!   deterministically via [`FakePlaybackBackend`] without touching real audio
//!   hardware, while production runs [`CpalPlaybackBackend`] on a dedicated
//!   stream owner thread (zero `unsafe`).
//! - [`AudioPlayer`] owns a seekable WAV source and active [`PlaybackHandle`],
//!   managing `load_and_play`, `pause`, `resume`, `seek`, `stop`, and `state`,
//!   always dropping the previous stream cleanly when switching tracks.
//! - [`WaveformPeaks`] / [`compute_waveform_peaks`] generate normalized
//!   `[0.0..=1.0]` amplitude buckets for scrubber rendering.

mod source;
use source::Window;
pub use source::{PlaybackSamples, WavSource};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::error::{AudioError, AudioResult};

/// Snapshot of the current [`AudioPlayer`] playback state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlaybackState {
    pub playing: bool,
    pub path: Option<PathBuf>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Normalized waveform peak summary for History/Meeting audio scrubber UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformPeaks {
    /// Peak amplitudes per bucket, normalized to `[0.0, 1.0]`.
    pub peaks: Vec<f32>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

impl WaveformPeaks {
    /// Decode a WAV file and compute `bucket_count` normalized peaks in `[0.0, 1.0]`.
    pub fn compute(path: impl AsRef<Path>, bucket_count: usize) -> AudioResult<Self> {
        let wav = WavSource::open(path.as_ref())?;
        Ok(Self {
            peaks: wav.peaks(bucket_count)?,
            duration_ms: frames_to_ms(u64::from(wav.frames), wav.spec.sample_rate),
            sample_rate: wav.spec.sample_rate,
            channels: wav.spec.channels,
        })
    }

    /// Compute `bucket_count` normalized peaks in `[0.0, 1.0]` from interleaved `f32` PCM samples.
    #[must_use]
    pub fn from_samples(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        bucket_count: usize,
    ) -> Self {
        let ch = usize::from(channels.max(1));
        let total_frames = samples.len() / ch;
        let duration_ms = frames_to_ms(total_frames as u64, sample_rate);
        let peaks = compute_peaks_from_interleaved(samples, channels, bucket_count);
        Self {
            peaks,
            duration_ms,
            sample_rate,
            channels,
        }
    }
}

/// Compute `bucket_count` normalized waveform peaks in `[0.0..=1.0]` for the WAV file at `path`.
pub fn compute_waveform_peaks(
    path: impl AsRef<Path>,
    bucket_count: usize,
) -> AudioResult<Vec<f32>> {
    Ok(WaveformPeaks::compute(path, bucket_count)?.peaks)
}

fn compute_peaks_from_interleaved(samples: &[f32], channels: u16, bucket_count: usize) -> Vec<f32> {
    if bucket_count == 0 {
        return Vec::new();
    }
    let ch = usize::from(channels);
    if ch == 0 || samples.len() < ch {
        return vec![0.0; bucket_count];
    }

    let total_frames = samples.len() / ch;
    let mut raw_peaks = vec![0.0f32; bucket_count];
    let mut max_peak = 0.0f32;

    for (bucket_idx, slot) in raw_peaks.iter_mut().enumerate() {
        let start_frame =
            (bucket_idx as u128 * total_frames as u128 / bucket_count as u128) as usize;
        let mut end_frame =
            (((bucket_idx + 1) as u128 * total_frames as u128) / bucket_count as u128) as usize;
        if end_frame <= start_frame {
            end_frame = (start_frame + 1).min(total_frames);
        }

        let start_sample = start_frame * ch;
        let end_sample = (end_frame * ch).min(samples.len());
        let mut bucket_max = 0.0f32;
        for &sample in &samples[start_sample..end_sample] {
            if sample.is_finite() {
                let abs = sample.abs();
                if abs > bucket_max {
                    bucket_max = abs;
                }
            }
        }
        *slot = bucket_max;
        if bucket_max > max_peak {
            max_peak = bucket_max;
        }
    }

    if max_peak > 0.0 {
        for peak in &mut raw_peaks {
            *peak = (*peak / max_peak).clamp(0.0, 1.0);
        }
    }

    raw_peaks
}

// ---------------------------------------------------------------------------
// WAV decoding & frame/millisecond conversions
// ---------------------------------------------------------------------------

fn map_hound_error(err: hound::Error) -> AudioError {
    match err {
        hound::Error::IoError(io_err) => AudioError::Io(io_err),
        other => AudioError::Wav(other.to_string()),
    }
}

#[must_use]
fn frames_to_ms(frames: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    let rate = u128::from(sample_rate);
    ((u128::from(frames) * 1000 + rate / 2) / rate) as u64
}

#[must_use]
fn ms_to_frames(ms: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    ((u128::from(ms) * u128::from(sample_rate)) / 1000) as u64
}

// ---------------------------------------------------------------------------
// PlaybackHandle & AudioPlaybackBackend trait
// ---------------------------------------------------------------------------

/// Handle to a running audio output stream. Dropping it stops playback cleanly.
pub struct PlaybackHandle {
    position_frames: Arc<AtomicU64>,
    finished: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    on_stop: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for PlaybackHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaybackHandle")
            .field("position_frames", &self.current_frame())
            .field("finished", &self.is_finished())
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

impl PlaybackHandle {
    /// Construct a new [`PlaybackHandle`] backed by shared atomic cursors and an optional teardown hook.
    #[must_use]
    pub fn new(
        position_frames: Arc<AtomicU64>,
        finished: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        on_stop: Option<Box<dyn FnOnce() + Send>>,
    ) -> Self {
        Self {
            position_frames,
            finished,
            stopped,
            on_stop,
        }
    }

    /// Current playback frame offset within the source buffer.
    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.position_frames.load(Ordering::Acquire)
    }

    /// Returns `true` once playback has reached the end of the buffer or been stopped.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// Returns `true` if [`PlaybackHandle::stop`] (or `Drop`) has been invoked.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Stop the stream idempotently and release underlying output resources.
    pub fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(teardown) = self.on_stop.take() {
            teardown();
        }
        self.finished.store(true, Ordering::Release);
    }
}

impl Drop for PlaybackHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Output streaming backend for [`AudioPlayer`].
pub trait AudioPlaybackBackend: Send + Sync {
    /// Open and start an output stream playing interleaved `f32` PCM samples from `start_frame`.
    fn start_stream(
        &self,
        samples_f32: PlaybackSamples,
        sample_rate: u32,
        channels: u16,
        start_frame: u64,
    ) -> AudioResult<PlaybackHandle>;
}

// ---------------------------------------------------------------------------
// Deterministic FakePlaybackBackend for unit tests
// ---------------------------------------------------------------------------

/// Metadata recorded by [`FakePlaybackBackend`] for each started stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeStreamRecord {
    pub id: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_frames: u64,
    pub start_frame: u64,
    pub stopped: bool,
    pub finished: bool,
}

struct FakeStreamEntry {
    id: u64,
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    start_frame: u64,
    position_frames: Arc<AtomicU64>,
    finished: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

#[derive(Default)]
struct FakeBackendState {
    next_id: u64,
    streams: Vec<FakeStreamEntry>,
    fail_next: Option<String>,
}

/// Deterministic, hardware-free [`AudioPlaybackBackend`] for unit tests.
///
/// Streams stay active at their `start_frame` until tests call [`Self::advance_frames`],
/// [`Self::finish_current`], or the player drops/stops the [`PlaybackHandle`].
#[derive(Debug, Default)]
pub struct FakePlaybackBackend {
    state: Arc<Mutex<FakeBackendState>>,
}

impl std::fmt::Debug for FakeBackendState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeBackendState")
            .field("next_id", &self.next_id)
            .field("stream_count", &self.streams.len())
            .field("fail_next", &self.fail_next)
            .finish()
    }
}

impl FakePlaybackBackend {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inject a one-shot error on the next [`AudioPlaybackBackend::start_stream`] call.
    pub fn fail_next_stream(&self, message: impl Into<String>) {
        self.state.lock().expect("fake backend lock").fail_next = Some(message.into());
    }

    /// Advance the most recently started (non-stopped) stream by `delta_frames`.
    /// Marks the stream finished if it reaches or passes `total_frames`.
    pub fn advance_frames(&self, delta_frames: u64) -> Option<u64> {
        let guard = self.state.lock().expect("fake backend lock");
        let entry = guard
            .streams
            .iter()
            .rev()
            .find(|s| !s.stopped.load(Ordering::Acquire))?;
        let cur = entry.position_frames.load(Ordering::Acquire);
        let next = cur.saturating_add(delta_frames).min(entry.total_frames);
        entry.position_frames.store(next, Ordering::Release);
        if next >= entry.total_frames {
            entry.finished.store(true, Ordering::Release);
        }
        Some(next)
    }

    /// Advance the latest active stream directly to the end and mark it finished.
    pub fn finish_current(&self) -> bool {
        let guard = self.state.lock().expect("fake backend lock");
        if let Some(entry) = guard
            .streams
            .iter()
            .rev()
            .find(|s| !s.stopped.load(Ordering::Acquire))
        {
            entry
                .position_frames
                .store(entry.total_frames, Ordering::Release);
            entry.finished.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Number of streams currently active (neither stopped nor finished).
    #[must_use]
    pub fn active_stream_count(&self) -> usize {
        let guard = self.state.lock().expect("fake backend lock");
        guard
            .streams
            .iter()
            .filter(|s| !s.stopped.load(Ordering::Acquire) && !s.finished.load(Ordering::Acquire))
            .count()
    }

    /// Total number of streams started so far.
    #[must_use]
    pub fn started_stream_count(&self) -> usize {
        self.state.lock().expect("fake backend lock").streams.len()
    }

    /// Total number of streams whose [`PlaybackHandle`] has been stopped/dropped.
    #[must_use]
    pub fn stopped_stream_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake backend lock")
            .streams
            .iter()
            .filter(|s| s.stopped.load(Ordering::Acquire))
            .count()
    }

    /// Snapshot of all streams created by this backend in chronological order.
    #[must_use]
    pub fn records(&self) -> Vec<FakeStreamRecord> {
        let guard = self.state.lock().expect("fake backend lock");
        guard
            .streams
            .iter()
            .map(|s| FakeStreamRecord {
                id: s.id,
                sample_rate: s.sample_rate,
                channels: s.channels,
                total_frames: s.total_frames,
                start_frame: s.start_frame,
                stopped: s.stopped.load(Ordering::Acquire),
                finished: s.finished.load(Ordering::Acquire),
            })
            .collect()
    }
}

impl AudioPlaybackBackend for FakePlaybackBackend {
    fn start_stream(
        &self,
        samples_f32: PlaybackSamples,
        sample_rate: u32,
        channels: u16,
        start_frame: u64,
    ) -> AudioResult<PlaybackHandle> {
        if sample_rate == 0 || channels == 0 {
            return Err(AudioError::InvalidFormat(
                "sample rate and channels must be non-zero".to_owned(),
            ));
        }

        let mut guard = self.state.lock().expect("fake backend lock");
        if let Some(msg) = guard.fail_next.take() {
            return Err(AudioError::StreamOpenFailed(msg));
        }

        let total_frames = samples_f32.frames(channels);
        let clamped_start = start_frame.min(total_frames);
        let position_frames = Arc::new(AtomicU64::new(clamped_start));
        let finished = Arc::new(AtomicBool::new(clamped_start >= total_frames));
        let stopped = Arc::new(AtomicBool::new(false));

        guard.next_id += 1;
        let id = guard.next_id;
        guard.streams.push(FakeStreamEntry {
            id,
            sample_rate,
            channels,
            total_frames,
            start_frame: clamped_start,
            position_frames: Arc::clone(&position_frames),
            finished: Arc::clone(&finished),
            stopped: Arc::clone(&stopped),
        });

        Ok(PlaybackHandle::new(
            position_frames,
            finished,
            stopped,
            None,
        ))
    }
}

// ---------------------------------------------------------------------------
// Real CpalPlaybackBackend (dedicated owner thread, zero `unsafe`)
// ---------------------------------------------------------------------------

/// Real hardware [`AudioPlaybackBackend`] streaming PCM `f32` to the system's
/// default output device via `cpal` on a dedicated owner thread.
#[derive(Debug, Default)]
pub struct CpalPlaybackBackend;

impl CpalPlaybackBackend {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// Stateful linear-interpolating PCM reader mapping source rate/channels onto the
/// hardware output stream's negotiated rate/channels.
struct PlaybackCursor {
    cue: Option<Arc<AtomicBool>>,
    samples: Window,
    src_channels: usize,
    total_src_frames: u64,
    out_channels: usize,
    step: f64,
    cursor_frame: f64,
    position_frames: Arc<AtomicU64>,
    finished: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

struct PlaybackCursorConfig {
    samples: PlaybackSamples,
    src_sample_rate: u32,
    src_channels: u16,
    start_frame: u64,
    out_sample_rate: u32,
    out_channels: u16,
    position_frames: Arc<AtomicU64>,
    finished: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl PlaybackCursor {
    fn new(cfg: PlaybackCursorConfig) -> AudioResult<Self> {
        let src_ch = usize::from(cfg.src_channels.max(1));
        let total_src_frames = cfg.samples.frames(cfg.src_channels.max(1));
        let clamped = cfg.start_frame.min(total_src_frames);
        Ok(Self {
            cue: match &cfg.samples {
                PlaybackSamples::Cued(_, cue) => Some(cue.clone()),
                _ => None,
            },
            samples: Window::new(cfg.samples, clamped)?,
            src_channels: src_ch,
            total_src_frames,
            out_channels: usize::from(cfg.out_channels.max(1)),
            step: f64::from(cfg.src_sample_rate) / f64::from(cfg.out_sample_rate.max(1)),
            cursor_frame: clamped as f64,
            position_frames: cfg.position_frames,
            finished: cfg.finished,
            stopped: cfg.stopped,
        })
    }

    #[inline]
    fn sample_src(&self, frame_idx: usize, ch: usize) -> f32 {
        let idx = frame_idx * self.src_channels + ch;
        self.samples.get(idx)
    }

    #[inline]
    fn interpolated_src(&self, idx0: usize, idx1: usize, frac: f32, ch: usize) -> f32 {
        let s0 = self.sample_src(idx0, ch);
        let s1 = self.sample_src(idx1, ch);
        s0 + (s1 - s0) * frac
    }

    fn fill_f32(&mut self, out: &mut [f32]) {
        if self.stopped.load(Ordering::Acquire)
            || self.finished.load(Ordering::Acquire)
            || self
                .cue
                .as_ref()
                .is_some_and(|cue| !cue.load(Ordering::Acquire))
        {
            out.fill(0.0);
            return;
        }

        let max_frame = self.total_src_frames as f64;
        let last_idx = self.total_src_frames.saturating_sub(1) as usize;

        for frame_out in out.chunks_exact_mut(self.out_channels) {
            if self.cursor_frame >= max_frame {
                frame_out.fill(0.0);
                self.position_frames
                    .store(self.total_src_frames, Ordering::Release);
                self.finished.store(true, Ordering::Release);
                continue;
            }

            let idx0 = (self.cursor_frame as usize).min(last_idx);
            let idx1 = (idx0 + 1).min(last_idx);
            if let Err(err) = self.samples.prepare(idx1, self.src_channels) {
                // Don't lose speech if the decoder briefly falls behind.
                frame_out.fill(0.);
                if err == mpsc::TryRecvError::Disconnected {
                    self.finished.store(true, Ordering::Release);
                }
                continue;
            }
            let frac = (self.cursor_frame - idx0 as f64) as f32;

            if self.src_channels == self.out_channels {
                for (ch, slot) in frame_out.iter_mut().enumerate() {
                    *slot = self.interpolated_src(idx0, idx1, frac, ch);
                }
            } else if self.src_channels == 1 {
                let mono = self.interpolated_src(idx0, idx1, frac, 0);
                frame_out.fill(mono);
            } else if self.out_channels == 1 {
                let mut sum = 0.0f32;
                for ch in 0..self.src_channels {
                    sum += self.interpolated_src(idx0, idx1, frac, ch);
                }
                frame_out[0] = sum / self.src_channels as f32;
            } else {
                let copy_ch = self.src_channels.min(self.out_channels);
                for (ch, slot) in frame_out.iter_mut().enumerate() {
                    if ch < copy_ch {
                        *slot = self.interpolated_src(idx0, idx1, frac, ch);
                    } else {
                        *slot = 0.0;
                    }
                }
            }

            self.cursor_frame += self.step;
        }

        let reported = (self.cursor_frame.floor() as u64).min(self.total_src_frames);
        self.position_frames.store(reported, Ordering::Release);
        if self.cursor_frame >= max_frame {
            self.finished.store(true, Ordering::Release);
        }
    }
}

fn select_output_config(
    device: &cpal::Device,
    preferred_rate: u32,
    preferred_channels: u16,
) -> AudioResult<cpal::SupportedStreamConfig> {
    let default_cfg = device
        .default_output_config()
        .map_err(|e| AudioError::StreamOpenFailed(format!("failed to query output config: {e}")))?;

    if default_cfg.sample_rate().0 == preferred_rate && default_cfg.channels() == preferred_channels
    {
        return Ok(default_cfg);
    }

    if let Ok(mut ranges) = device.supported_output_configs()
        && let Some(range) = ranges.find(|r| {
            r.channels() == preferred_channels
                && r.min_sample_rate().0 <= preferred_rate
                && r.max_sample_rate().0 >= preferred_rate
        })
    {
        return Ok(range.with_sample_rate(cpal::SampleRate(preferred_rate)));
    }

    Ok(default_cfg)
}

fn build_cpal_output_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    mut cursor: PlaybackCursor,
) -> AudioResult<cpal::Stream> {
    let config: cpal::StreamConfig = supported.clone().into();
    let finished_on_err = Arc::clone(&cursor.finished);
    let err_cb = move |err: cpal::StreamError| {
        warn!(error = %err, "cpal playback stream error");
        finished_on_err.store(true, Ordering::Release);
    };

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                cursor.fill_f32(data);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut scratch = Vec::new();
            device.build_output_stream(
                &config,
                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(data.len(), 0.0);
                    cursor.fill_f32(&mut scratch);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        let clamped = src.clamp(-1.0, 1.0);
                        *dst = (clamped * f32::from(i16::MAX)) as i16;
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let mut scratch = Vec::new();
            device.build_output_stream(
                &config,
                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(data.len(), 0.0);
                    cursor.fill_f32(&mut scratch);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        let norm = (src.clamp(-1.0, 1.0) + 1.0) * 0.5;
                        *dst = (norm * f32::from(u16::MAX)) as u16;
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::I32 => {
            let mut scratch = Vec::new();
            device.build_output_stream(
                &config,
                move |data: &mut [i32], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(data.len(), 0.0);
                    cursor.fill_f32(&mut scratch);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        let clamped = f64::from(src.clamp(-1.0, 1.0));
                        *dst = (clamped * f64::from(i32::MAX)) as i32;
                    }
                },
                err_cb,
                None,
            )
        }
        cpal::SampleFormat::U8 => {
            let mut scratch = Vec::new();
            device.build_output_stream(
                &config,
                move |data: &mut [u8], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(data.len(), 0.0);
                    cursor.fill_f32(&mut scratch);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        let norm = (src.clamp(-1.0, 1.0) + 1.0) * 0.5;
                        *dst = (norm * f32::from(u8::MAX)) as u8;
                    }
                },
                err_cb,
                None,
            )
        }
        other => {
            return Err(AudioError::InvalidFormat(format!(
                "unsupported cpal output sample format: {other:?}"
            )));
        }
    }
    .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

    stream
        .play()
        .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;
    Ok(stream)
}

impl AudioPlaybackBackend for CpalPlaybackBackend {
    fn start_stream(
        &self,
        samples_f32: PlaybackSamples,
        sample_rate: u32,
        channels: u16,
        start_frame: u64,
    ) -> AudioResult<PlaybackHandle> {
        if sample_rate == 0 || channels == 0 {
            return Err(AudioError::InvalidFormat(
                "sample rate and channels must be non-zero".to_owned(),
            ));
        }

        let total_frames = samples_f32.frames(channels);
        let clamped_start = start_frame.min(total_frames);
        let position_frames = Arc::new(AtomicU64::new(clamped_start));
        let finished = Arc::new(AtomicBool::new(clamped_start >= total_frames));
        let stopped = Arc::new(AtomicBool::new(false));

        if clamped_start >= total_frames {
            return Ok(PlaybackHandle::new(
                position_frames,
                finished,
                stopped,
                None,
            ));
        }

        let pos_bg = Arc::clone(&position_frames);
        let fin_bg = Arc::clone(&finished);
        let stop_bg = Arc::clone(&stopped);

        let (ready_tx, ready_rx) = mpsc::channel::<AudioResult<()>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let owner_thread: JoinHandle<()> = thread::Builder::new()
            .name("ow-cpal-playback".to_owned())
            .spawn(move || {
                let open_res = (|| -> AudioResult<cpal::Stream> {
                    let host = cpal::default_host();
                    let device = host.default_output_device().ok_or_else(|| {
                        AudioError::DeviceNotFound("no default audio output device".to_owned())
                    })?;
                    let supported = select_output_config(&device, sample_rate, channels)?;
                    let cursor = PlaybackCursor::new(PlaybackCursorConfig {
                        samples: samples_f32,
                        src_sample_rate: sample_rate,
                        src_channels: channels,
                        start_frame: clamped_start,
                        out_sample_rate: supported.sample_rate().0,
                        out_channels: supported.channels(),
                        position_frames: Arc::clone(&pos_bg),
                        finished: Arc::clone(&fin_bg),
                        stopped: Arc::clone(&stop_bg),
                    })?;
                    debug!(
                        src_rate = sample_rate,
                        src_channels = channels,
                        out_rate = supported.sample_rate().0,
                        out_channels = supported.channels(),
                        start_frame = clamped_start,
                        "opened cpal playback stream"
                    );
                    build_cpal_output_stream(&device, &supported, cursor)
                })();

                match open_res {
                    Ok(stream) => {
                        let _ = ready_tx.send(Ok(()));
                        loop {
                            if stop_bg.load(Ordering::Acquire) || fin_bg.load(Ordering::Acquire) {
                                break;
                            }
                            match stop_rx.recv_timeout(Duration::from_millis(25)) {
                                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                            }
                        }
                        // Drop `cpal::Stream` cleanly on its owner thread.
                        drop(stream);
                    }
                    Err(err) => {
                        fin_bg.store(true, Ordering::Release);
                        let _ = ready_tx.send(Err(err));
                    }
                }
            })
            .map_err(|e| AudioError::StreamOpenFailed(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => {
                let teardown: Box<dyn FnOnce() + Send> = Box::new(move || {
                    let _ = stop_tx.send(());
                    let _ = owner_thread.join();
                });
                Ok(PlaybackHandle::new(
                    position_frames,
                    finished,
                    stopped,
                    Some(teardown),
                ))
            }
            Ok(Err(err)) => {
                let _ = owner_thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = owner_thread.join();
                Err(AudioError::StreamOpenFailed(
                    "playback owner thread exited before initializing stream".to_owned(),
                ))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// AudioPlayer
// ---------------------------------------------------------------------------

struct LoadedTrack {
    path: PathBuf,
    samples: PlaybackSamples,
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    duration_ms: u64,
}

#[derive(Default)]
struct PlayerInner {
    track: Option<LoadedTrack>,
    handle: Option<PlaybackHandle>,
    paused_frame: u64,
    playing: bool,
}

impl PlayerInner {
    fn sync_handle_state(&mut self) {
        let Some(ref track) = self.track else {
            self.handle = None;
            self.paused_frame = 0;
            self.playing = false;
            return;
        };
        let total = track.total_frames;
        let finished = if let Some(ref handle) = self.handle {
            let cur = handle.current_frame().min(total);
            self.paused_frame = cur;
            handle.is_finished()
        } else {
            false
        };
        if finished {
            self.handle = None;
            self.playing = false;
        }
    }

    fn snapshot(&mut self) -> PlaybackState {
        self.sync_handle_state();
        let Some(ref track) = self.track else {
            return PlaybackState::default();
        };
        let cur_frame = self
            .handle
            .as_ref()
            .map_or(self.paused_frame, PlaybackHandle::current_frame)
            .min(track.total_frames);
        let position_ms = frames_to_ms(cur_frame, track.sample_rate).min(track.duration_ms);
        PlaybackState {
            playing: self.playing,
            path: Some(track.path.clone()),
            position_ms,
            duration_ms: track.duration_ms,
            sample_rate: track.sample_rate,
            channels: track.channels,
        }
    }
}

/// Thread-safe WAV audio player supporting play, pause, resume, seek, and stop.
///
/// Drops the previous stream cleanly before starting a new stream or track.
pub struct AudioPlayer {
    backend: Arc<dyn AudioPlaybackBackend>,
    inner: Mutex<PlayerInner>,
}

impl std::fmt::Debug for AudioPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioPlayer")
            .field("state", &self.state())
            .finish()
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    /// Create an [`AudioPlayer`] backed by the real [`CpalPlaybackBackend`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_backend(Arc::new(CpalPlaybackBackend::new()))
    }

    /// Create an [`AudioPlayer`] with a custom [`AudioPlaybackBackend`] (e.g., [`FakePlaybackBackend`]).
    #[must_use]
    pub fn with_backend(backend: Arc<dyn AudioPlaybackBackend>) -> Self {
        Self {
            backend,
            inner: Mutex::new(PlayerInner::default()),
        }
    }

    /// Load a WAV file from `path` and begin playback at `start_ms` (clamped to `[0, duration_ms]`).
    ///
    /// Cleanly drops any previously active stream before opening the new stream.
    /// If loading/decoding `path` fails, the current state is left unchanged and an error is returned.
    pub fn load_and_play(
        &self,
        path: impl AsRef<Path>,
        start_ms: u64,
    ) -> AudioResult<PlaybackState> {
        let path_buf = path.as_ref().to_path_buf();
        let wav = WavSource::open(&path_buf)?;
        let spec = wav.spec;
        let total_frames = u64::from(wav.frames);
        let start_frame = ms_to_frames(start_ms, spec.sample_rate).min(total_frames);
        let samples = PlaybackSamples::Wav(wav);

        let mut inner = self.inner.lock().expect("player lock poisoned");

        // Cleanly stop and drop any previous stream before opening the new one.
        if let Some(mut prev) = inner.handle.take() {
            prev.stop();
        }

        let (handle, playing) = if start_frame < total_frames {
            let handle = self.backend.start_stream(
                samples.clone(),
                spec.sample_rate,
                spec.channels,
                start_frame,
            )?;
            let is_playing = !handle.is_finished();
            (Some(handle), is_playing)
        } else {
            (None, false)
        };

        inner.track = Some(LoadedTrack {
            path: path_buf,
            samples,
            sample_rate: spec.sample_rate,
            channels: spec.channels,
            total_frames,
            duration_ms: frames_to_ms(total_frames, spec.sample_rate),
        });
        inner.paused_frame = start_frame;
        inner.handle = handle;
        inner.playing = playing;

        Ok(inner.snapshot())
    }

    /// Pause playback while retaining the loaded track and exact playback position.
    pub fn pause(&self) -> PlaybackState {
        let mut inner = self.inner.lock().expect("player lock poisoned");
        inner.sync_handle_state();
        if let Some(mut handle) = inner.handle.take() {
            if let Some(ref track) = inner.track {
                inner.paused_frame = handle.current_frame().min(track.total_frames);
            }
            handle.stop();
        }
        inner.playing = false;
        inner.snapshot()
    }

    /// Resume playback from the current paused position (or restart from 0 ms if at end of track).
    pub fn resume(&self) -> AudioResult<PlaybackState> {
        let mut inner = self.inner.lock().expect("player lock poisoned");
        inner.sync_handle_state();

        if inner.playing && inner.handle.is_some() {
            return Ok(inner.snapshot());
        }

        let (samples, sample_rate, channels, total_frames) = {
            let Some(ref track) = inner.track else {
                return Err(AudioError::InvalidFormat(
                    "no audio track is loaded".to_owned(),
                ));
            };
            (
                track.samples.clone(),
                track.sample_rate,
                track.channels,
                track.total_frames,
            )
        };

        let start_frame = if inner.paused_frame >= total_frames {
            0
        } else {
            inner.paused_frame
        };

        if let Some(mut prev) = inner.handle.take() {
            prev.stop();
        }

        let handle = self
            .backend
            .start_stream(samples, sample_rate, channels, start_frame)?;
        let is_playing = !handle.is_finished();
        inner.paused_frame = start_frame;
        inner.handle = Some(handle);
        inner.playing = is_playing;

        Ok(inner.snapshot())
    }

    /// Seek within the currently loaded track to `position_ms` (clamped to `[0, duration_ms]`).
    ///
    /// If currently playing, restarts streaming cleanly from the new position; if paused,
    /// updates the position while remaining paused.
    pub fn seek(&self, position_ms: u64) -> AudioResult<PlaybackState> {
        let mut inner = self.inner.lock().expect("player lock poisoned");
        inner.sync_handle_state();

        let (samples, sample_rate, channels, total_frames) = {
            let Some(ref track) = inner.track else {
                return Err(AudioError::InvalidFormat(
                    "no audio track is loaded".to_owned(),
                ));
            };
            (
                track.samples.clone(),
                track.sample_rate,
                track.channels,
                track.total_frames,
            )
        };

        let was_playing = inner.playing;
        let target_frame = ms_to_frames(position_ms, sample_rate).min(total_frames);

        if let Some(mut prev) = inner.handle.take() {
            prev.stop();
        }

        inner.paused_frame = target_frame;
        if was_playing && target_frame < total_frames {
            let handle = self
                .backend
                .start_stream(samples, sample_rate, channels, target_frame)?;
            let is_playing = !handle.is_finished();
            inner.handle = Some(handle);
            inner.playing = is_playing;
        } else {
            inner.playing = false;
        }

        Ok(inner.snapshot())
    }

    /// Stop playback, drop the active stream, and unload the current track.
    pub fn stop(&self) -> PlaybackState {
        let mut inner = self.inner.lock().expect("player lock poisoned");
        if let Some(mut handle) = inner.handle.take() {
            handle.stop();
        }
        inner.track = None;
        inner.paused_frame = 0;
        inner.playing = false;
        PlaybackState::default()
    }

    /// Return the current [`PlaybackState`] snapshot.
    #[must_use]
    pub fn state(&self) -> PlaybackState {
        let mut inner = self.inner.lock().expect("player lock poisoned");
        inner.snapshot()
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(mut handle) = inner.handle.take()
        {
            handle.stop();
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

    use tempfile::TempDir;

    use super::*;
    use crate::wav::write_wav_pcm16;

    fn write_sine_wav(
        dir: &Path,
        name: &str,
        sample_rate: u32,
        channels: u16,
        duration_ms: u64,
        amplitude: f32,
    ) -> PathBuf {
        let frames = ((u128::from(duration_ms) * u128::from(sample_rate)) / 1000) as usize;
        let mut samples = Vec::with_capacity(frames * usize::from(channels));
        for i in 0..frames {
            let t = i as f32 / sample_rate as f32;
            let val = ((2.0 * PI * 440.0 * t).sin() * amplitude * f32::from(i16::MAX)) as i16;
            for _ in 0..channels {
                samples.push(val);
            }
        }
        let path = dir.join(name);
        write_wav_pcm16(&path, &samples, sample_rate, channels).expect("write test wav");
        path
    }

    #[test]
    fn wav_load_duration_and_seek_bounds() {
        let dir = TempDir::new().unwrap();
        let wav = write_sine_wav(dir.path(), "clip.wav", 16_000, 1, 2_000, 0.5);

        let backend = Arc::new(FakePlaybackBackend::new());
        let player = AudioPlayer::with_backend(backend.clone());

        assert_eq!(player.state(), PlaybackState::default());

        let st = player.load_and_play(&wav, 0).unwrap();
        assert!(st.playing);
        assert_eq!(st.path.as_deref(), Some(wav.as_path()));
        assert_eq!(st.duration_ms, 2_000);
        assert_eq!(st.position_ms, 0);
        assert_eq!(st.sample_rate, 16_000);
        assert_eq!(st.channels, 1);
        assert_eq!(backend.active_stream_count(), 1);

        // Seek past duration clamps cleanly to duration_ms and stops active playback.
        let end = player.seek(99_999).unwrap();
        assert!(!end.playing);
        assert_eq!(end.position_ms, 2_000);
        assert_eq!(end.duration_ms, 2_000);
        assert_eq!(backend.active_stream_count(), 0);
        assert_eq!(backend.stopped_stream_count(), 1);

        // Seek back into bounds while paused stays paused at target position.
        let mid = player.seek(750).unwrap();
        assert!(!mid.playing);
        assert_eq!(mid.position_ms, 750);

        // Loading with start_ms beyond duration clamps to duration_ms without panicking.
        let clamped = player.load_and_play(&wav, 50_000).unwrap();
        assert!(!clamped.playing);
        assert_eq!(clamped.position_ms, 2_000);
        assert_eq!(clamped.duration_ms, 2_000);
    }

    #[test]
    fn play_pause_resume_seek_stop_transitions() {
        let dir = TempDir::new().unwrap();
        let wav = write_sine_wav(dir.path(), "meeting.wav", 44_100, 2, 1_000, 0.8);

        let backend = Arc::new(FakePlaybackBackend::new());
        let player = AudioPlayer::with_backend(backend.clone());

        // Play from 200 ms.
        let s1 = player.load_and_play(&wav, 200).unwrap();
        assert!(s1.playing);
        assert_eq!(s1.position_ms, 200);
        assert_eq!(s1.duration_ms, 1_000);
        assert_eq!(s1.sample_rate, 44_100);
        assert_eq!(s1.channels, 2);

        // Advance 300 ms worth of frames deterministically.
        backend.advance_frames(ms_to_frames(300, 44_100));
        assert_eq!(player.state().position_ms, 500);
        assert!(player.state().playing);

        // Pause freezes position and stops active output stream.
        let s2 = player.pause();
        assert!(!s2.playing);
        assert_eq!(s2.position_ms, 500);
        assert_eq!(backend.active_stream_count(), 0);
        assert_eq!(backend.stopped_stream_count(), 1);

        // Resume starts a fresh stream right at 500 ms.
        let s3 = player.resume().unwrap();
        assert!(s3.playing);
        assert_eq!(s3.position_ms, 500);
        assert_eq!(backend.active_stream_count(), 1);
        assert_eq!(backend.started_stream_count(), 2);

        // Seek while playing drops stream #2 and starts stream #3 at 800 ms.
        let s4 = player.seek(800).unwrap();
        assert!(s4.playing);
        assert_eq!(s4.position_ms, 800);
        assert_eq!(backend.active_stream_count(), 1);
        assert_eq!(backend.started_stream_count(), 3);
        assert_eq!(backend.stopped_stream_count(), 2);

        // Natural finish transitions playing -> false and position -> duration_ms.
        assert!(backend.finish_current());
        let finished_state = player.state();
        assert!(!finished_state.playing);
        assert_eq!(finished_state.position_ms, 1_000);

        // Resuming from natural end replays cleanly from 0 ms.
        let replayed = player.resume().unwrap();
        assert!(replayed.playing);
        assert_eq!(replayed.position_ms, 0);
        assert_eq!(backend.started_stream_count(), 4);

        // Stop tears down stream and clears track metadata.
        let stopped = player.stop();
        assert_eq!(stopped, PlaybackState::default());
        assert_eq!(backend.active_stream_count(), 0);
        assert_eq!(backend.stopped_stream_count(), 4);

        // Resume / seek after stop errors cleanly because no track is loaded.
        assert!(player.resume().is_err());
        assert!(player.seek(100).is_err());
    }

    #[test]
    fn switching_tracks_cleanly_drops_previous_stream() {
        let dir = TempDir::new().unwrap();
        let track_a = write_sine_wav(dir.path(), "a.wav", 16_000, 1, 1_000, 0.4);
        let track_b = write_sine_wav(dir.path(), "b.wav", 48_000, 2, 1_500, 0.6);

        let backend = Arc::new(FakePlaybackBackend::new());
        let player = AudioPlayer::with_backend(backend.clone());

        let sa = player.load_and_play(&track_a, 0).unwrap();
        assert_eq!(sa.path.as_deref(), Some(track_a.as_path()));
        assert_eq!(backend.active_stream_count(), 1);

        let sb = player.load_and_play(&track_b, 250).unwrap();
        assert!(sb.playing);
        assert_eq!(sb.path.as_deref(), Some(track_b.as_path()));
        assert_eq!(sb.sample_rate, 48_000);
        assert_eq!(sb.channels, 2);
        assert_eq!(sb.position_ms, 250);
        assert_eq!(sb.duration_ms, 1_500);

        let records = backend.records();
        assert_eq!(records.len(), 2);
        assert!(records[0].stopped, "previous stream must be stopped");
        assert!(!records[1].stopped, "new stream must remain active");
        assert_eq!(backend.active_stream_count(), 1);
    }

    #[test]
    fn waveform_peaks_buckets_and_normalization() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("ramp.wav");

        // 4 segments of 400 frames each (total 1600 frames = 100 ms at 16 kHz):
        // silence (0.0), quarter (0.25), half (0.5), full (1.0).
        let mut samples = Vec::with_capacity(1600);
        samples.extend(std::iter::repeat_n(0i16, 400));
        samples.extend(std::iter::repeat_n(8_192i16, 400));
        samples.extend(std::iter::repeat_n(-16_384i16, 400));
        samples.extend(std::iter::repeat_n(32_767i16, 400));
        write_wav_pcm16(&path, &samples, 16_000, 1).unwrap();

        let peaks = compute_waveform_peaks(&path, 4).unwrap();
        assert_eq!(peaks.len(), 4);
        assert!(peaks[0] < 0.001);
        assert!((peaks[1] - 0.25).abs() < 0.01);
        assert!((peaks[2] - 0.5).abs() < 0.01);
        assert!((peaks[3] - 1.0).abs() < 0.001);
        assert!(peaks.iter().all(|&p| (0.0..=1.0).contains(&p)));

        // Zero buckets returns empty vector cleanly.
        assert!(compute_waveform_peaks(&path, 0).unwrap().is_empty());

        // Silent WAV produces all zeros (never NaN).
        let silent_path = dir.path().join("silent.wav");
        write_wav_pcm16(&silent_path, &[0i16; 800], 16_000, 1).unwrap();
        let silent_peaks = compute_waveform_peaks(&silent_path, 8).unwrap();
        assert_eq!(silent_peaks, vec![0.0; 8]);

        // More buckets than frames still yields finite normalized buckets.
        let tiny_path = dir.path().join("tiny.wav");
        write_wav_pcm16(&tiny_path, &[0i16, 16_384, 32_767], 16_000, 1).unwrap();
        let tiny_peaks = compute_waveform_peaks(&tiny_path, 6).unwrap();
        assert_eq!(tiny_peaks.len(), 6);
        assert!(
            tiny_peaks
                .iter()
                .all(|p| p.is_finite() && (0.0..=1.0).contains(p))
        );
        assert!((tiny_peaks[5] - 1.0).abs() < 0.001);
    }

    #[test]
    fn corrupt_missing_and_empty_files_return_errors() {
        let dir = TempDir::new().unwrap();
        let backend = Arc::new(FakePlaybackBackend::new());
        let player = AudioPlayer::with_backend(backend.clone());

        // Missing file
        let missing = dir.path().join("does_not_exist.wav");
        assert!(matches!(
            player.load_and_play(&missing, 0),
            Err(AudioError::Io(_))
        ));
        assert!(matches!(
            compute_waveform_peaks(&missing, 16),
            Err(AudioError::Io(_))
        ));

        // Corrupt non-WAV file
        let corrupt = dir.path().join("corrupt.wav");
        std::fs::write(&corrupt, b"not a valid RIFF/WAVE file").unwrap();
        assert!(matches!(
            player.load_and_play(&corrupt, 0),
            Err(AudioError::Wav(_))
        ));
        assert!(matches!(
            compute_waveform_peaks(&corrupt, 16),
            Err(AudioError::Wav(_))
        ));

        // Empty (0-frame) WAV file
        let empty = dir.path().join("empty.wav");
        write_wav_pcm16(&empty, &[], 16_000, 1).unwrap();
        assert!(matches!(
            player.load_and_play(&empty, 0),
            Err(AudioError::InvalidFormat(_))
        ));
        assert!(matches!(
            compute_waveform_peaks(&empty, 16),
            Err(AudioError::InvalidFormat(_))
        ));

        // Directory path rejected cleanly
        assert!(matches!(
            player.load_and_play(dir.path(), 0),
            Err(AudioError::Io(_))
        ));

        // Failed stream open leaves no active stream
        let valid = write_sine_wav(dir.path(), "valid.wav", 16_000, 1, 500, 0.5);
        backend.fail_next_stream("simulated device busy");
        assert!(matches!(
            player.load_and_play(&valid, 0),
            Err(AudioError::StreamOpenFailed(_))
        ));
        assert_eq!(backend.active_stream_count(), 0);
    }

    #[test]
    fn playback_cursor_resamples_and_remixes_cleanly() {
        // 16 kHz mono -> 32 kHz stereo (step = 0.5, mono duplicated to L/R).
        let samples = Arc::new(vec![0.0f32, 0.5, 1.0, 0.5]);
        let pos = Arc::new(AtomicU64::new(0));
        let fin = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let cue = Arc::new(AtomicBool::new(false));
        let mut cursor = PlaybackCursor::new(PlaybackCursorConfig {
            samples: PlaybackSamples::Cued(samples, cue.clone()),
            src_sample_rate: 16_000,
            src_channels: 1,
            start_frame: 0,
            out_sample_rate: 32_000,
            out_channels: 2,
            position_frames: Arc::clone(&pos),
            finished: Arc::clone(&fin),
            stopped: Arc::clone(&stop),
        })
        .unwrap();

        let mut out = vec![0.0f32; 20]; // 10 stereo output frames (> 8 needed for 4 src frames)
        out.fill(1.);
        cursor.fill_f32(&mut out);
        assert_eq!(out, [0.; 20]);
        assert_eq!(pos.load(Ordering::Acquire), 0);
        assert!(!fin.load(Ordering::Acquire));
        cue.store(true, Ordering::Release);
        cursor.fill_f32(&mut out);

        // First stereo frame = src[0] = 0.0
        assert!((out[0] - 0.0).abs() < 1e-5);
        assert!((out[1] - 0.0).abs() < 1e-5);
        // Second stereo frame = midpoint between src[0] and src[1] = 0.25
        assert!((out[2] - 0.25).abs() < 1e-5);
        assert!((out[3] - 0.25).abs() < 1e-5);
        // Trailing frames past end are zero-filled and marked finished.
        assert_eq!(out[18], 0.0);
        assert_eq!(out[19], 0.0);
        assert!(fin.load(Ordering::Acquire));
        assert_eq!(pos.load(Ordering::Acquire), 4);
    }

    #[test]
    #[ignore = "interactive"]
    fn cpal_live_hardware_playback_smoke() {
        let dir = TempDir::new().unwrap();
        let wav = write_sine_wav(dir.path(), "tone.wav", 44_100, 1, 250, 0.15);
        let player = AudioPlayer::new();
        let state = player.load_and_play(&wav, 0).expect("open default output");
        assert!(state.playing);
        thread::sleep(Duration::from_millis(350));
        let final_state = player.stop();
        assert!(!final_state.playing);
    }
}
