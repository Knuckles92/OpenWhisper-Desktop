//! Pure-Rust audio DSP: PCM conversion, downmixing, Hann-windowed sinc resampling,
//! DC offset removal, loudness metering, waveform/ribbon bar meters, silence trimming,
//! and energy-aware window splitting.

use std::collections::VecDeque;
use std::f64::consts::PI;

use crate::error::{AudioError, AudioResult};

/// Target sample rate expected by OpenWhisper's speech recognition engines (16 kHz).
pub const TARGET_SAMPLE_RATE_HZ: u32 = 16_000;

/// Common capture sample rate used by desktop microphones when not overridden.
pub const DEFAULT_CAPTURE_SAMPLE_RATE_HZ: u32 = 44_100;

/// Floor of the dBFS level histogram used for adaptive post-roll and metering.
pub const LEVEL_HISTOGRAM_MIN_DB: f64 = -120.0;

/// Ceiling of the dBFS level histogram.
pub const LEVEL_HISTOGRAM_MAX_DB: f64 = 0.0;

/// Loudness meter display floor (dBFS), matching OpenWhisper's `uimath/loudness`.
pub const LOUDNESS_FLOOR_DB: f64 = -60.0;

/// Loudness meter display ceiling (dBFS), matching OpenWhisper's `uimath/loudness`.
pub const LOUDNESS_CEILING_DB: f64 = -12.0;

/// Number of history samples retained by `VoiceRibbonMeter`.
pub const RIBBON_SAMPLES: usize = 100;

/// Total duration (seconds) represented by the ribbon meter history.
pub const RIBBON_HISTORY_SECS: f64 = 2.2;

/// Exponential release time constant (seconds) for ribbon bar ballistics.
pub const RIBBON_RELEASE_SECS: f64 = 0.06;

/// Maximum window length (30 s at 16 kHz) for `WindowSplitter`.
pub const WINDOW_MAX_SAMPLES: usize = 30 * TARGET_SAMPLE_RATE_HZ as usize;

/// Minimum window search boundary (24 s at 16 kHz) for `WindowSplitter`.
pub const WINDOW_MIN_SAMPLES: usize = 24 * TARGET_SAMPLE_RATE_HZ as usize;

/// Energy block size (100 ms at 16 kHz) for `WindowSplitter`.
pub const WINDOW_SPLIT_BLOCK_SAMPLES: usize = 1_600;

const SINC_LOBES: usize = 4;
const MAX_HALF_WIDTH: usize = 32;

// ---------------------------------------------------------------------------
// PCM conversion
// ---------------------------------------------------------------------------

/// Convert a single normalized `f32` sample (`[-1.0, 1.0]`) to `i16` PCM.
///
/// Uses `round_ties_even` scaled by `32768.0` and clamps to `[-32768, 32767]`,
/// matching OpenWhisper's Python/NumPy PCM conversion. Non-finite inputs map to `0`.
#[must_use]
pub fn f32_to_i16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    let scaled = (f64::from(sample) * 32_768.0).round_ties_even();
    scaled.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

/// Convert a single `i16` PCM sample to normalized `f32` (`[-1.0, ~1.0)`).
#[must_use]
pub fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / 32_768.0
}

/// Convert a slice of normalized `f32` samples to `i16` PCM.
#[must_use]
pub fn pcm_f32_to_i16(samples: &[f32]) -> Vec<i16> {
    samples.iter().copied().map(f32_to_i16).collect()
}

/// Convert a slice of `i16` PCM samples to normalized `f32`.
#[must_use]
pub fn pcm_i16_to_f32(samples: &[i16]) -> Vec<f32> {
    samples.iter().copied().map(i16_to_f32).collect()
}

/// Encode `i16` samples into little-endian PCM16 bytes.
#[must_use]
pub fn pcm_i16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Decode little-endian PCM16 bytes into `i16` samples. Any trailing odd byte is ignored.
#[must_use]
pub fn pcm_le_bytes_to_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&chunk| i16::from_le_bytes(chunk))
        .collect()
}

// ---------------------------------------------------------------------------
// Multi-channel downmixing
// ---------------------------------------------------------------------------

/// Downmix interleaved multi-channel `f32` audio to mono by averaging channels per frame.
///
/// Any incomplete trailing frame is ignored. Returns an empty `Vec` if `channels == 0`.
#[must_use]
pub fn downmix_to_mono_f32(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if ch == 1 {
        return interleaved.to_vec();
    }
    let inv = 1.0 / (ch as f64);
    interleaved
        .chunks_exact(ch)
        .map(|frame| {
            let sum: f64 = frame.iter().map(|&s| f64::from(s)).sum();
            (sum * inv) as f32
        })
        .collect()
}

/// Downmix interleaved multi-channel `i16` audio to mono by averaging channels per frame.
///
/// Any incomplete trailing frame is ignored. Returns an empty `Vec` if `channels == 0`.
#[must_use]
pub fn downmix_to_mono_i16(interleaved: &[i16], channels: u16) -> Vec<i16> {
    let ch = usize::from(channels);
    if ch == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if ch == 1 {
        return interleaved.to_vec();
    }
    let inv = 1.0 / (ch as f64);
    interleaved
        .chunks_exact(ch)
        .map(|frame| {
            let sum: f64 = frame.iter().map(|&s| f64::from(s)).sum();
            (sum * inv)
                .round_ties_even()
                .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
        })
        .collect()
}

/// ITU-R BS.775-3 center channel downmix gain (`1 / sqrt(2)`, approximately `-3.01 dB`).
pub const BS775_CENTER_GAIN: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// ITU-R BS.775-3 surround channel downmix gain (`1 / sqrt(2)`, approximately `-3.01 dB`).
pub const BS775_SURROUND_GAIN: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Downmix interleaved multi-channel `f32` audio to interleaved stereo `[L, R, ...]` using
/// ITU-R BS.775-3 surround coefficients (excluding LFE on 5.1/7.1 layouts and normalizing by
/// peak channel weight sum to avoid clipping full-scale coherent signals).
///
/// Channel layouts follow standard SMPTE/WAVEFORMATEXTENSIBLE/PulseAudio order:
/// - `3`: `FL, FR, FC`
/// - `4`: `FL, FR, SL, SR`
/// - `5`: `FL, FR, FC, SL, SR` (5.0)
/// - `6`: `FL, FR, FC, LFE, SL, SR` (5.1; `LFE` excluded)
/// - `8`: `FL, FR, FC, LFE, SL, SR, BL, BR` (7.1; `LFE` excluded)
///
/// Any incomplete trailing frame is ignored. Returns an empty `Vec` if `channels == 0`.
#[must_use]
pub fn downmix_bs775_to_stereo_f32(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if ch == 2 {
        let usable = interleaved.len() - (interleaved.len() % 2);
        return interleaved[..usable].to_vec();
    }
    let frames = interleaved.len() / ch;
    let mut out = Vec::with_capacity(frames * 2);
    let c = BS775_CENTER_GAIN;
    let s = BS775_SURROUND_GAIN;

    match ch {
        1 => {
            for &m in interleaved {
                out.push(m);
                out.push(m);
            }
        }
        3 => {
            // FL, FR, FC
            let norm = 1.0 / (1.0 + c);
            for f in interleaved.as_chunks::<3>().0 {
                let fc = c * f64::from(f[2]);
                out.push(((f64::from(f[0]) + fc) * norm) as f32);
                out.push(((f64::from(f[1]) + fc) * norm) as f32);
            }
        }
        4 => {
            // Quad: FL, FR, SL, SR
            let norm = 1.0 / (1.0 + s);
            for f in interleaved.as_chunks::<4>().0 {
                out.push(((f64::from(f[0]) + s * f64::from(f[2])) * norm) as f32);
                out.push(((f64::from(f[1]) + s * f64::from(f[3])) * norm) as f32);
            }
        }
        5 => {
            // 5.0: FL, FR, FC, SL, SR
            let norm = 1.0 / (1.0 + c + s);
            for f in interleaved.as_chunks::<5>().0 {
                let fc = c * f64::from(f[2]);
                out.push(((f64::from(f[0]) + fc + s * f64::from(f[3])) * norm) as f32);
                out.push(((f64::from(f[1]) + fc + s * f64::from(f[4])) * norm) as f32);
            }
        }
        6 => {
            // 5.1: FL, FR, FC, LFE (ignored), SL, SR
            let norm = 1.0 / (1.0 + c + s);
            for f in interleaved.as_chunks::<6>().0 {
                let fc = c * f64::from(f[2]);
                out.push(((f64::from(f[0]) + fc + s * f64::from(f[4])) * norm) as f32);
                out.push(((f64::from(f[1]) + fc + s * f64::from(f[5])) * norm) as f32);
            }
        }
        8 => {
            // 7.1: FL, FR, FC, LFE (ignored), SL, SR, BL, BR
            let norm = 1.0 / (1.0 + c + 2.0 * s);
            for f in interleaved.as_chunks::<8>().0 {
                let fc = c * f64::from(f[2]);
                let lo = f64::from(f[0]) + fc + s * (f64::from(f[4]) + f64::from(f[6]));
                let ro = f64::from(f[1]) + fc + s * (f64::from(f[5]) + f64::from(f[7]));
                out.push((lo * norm) as f32);
                out.push((ro * norm) as f32);
            }
        }
        _ => {
            // Generic fallback for uncommon channel layouts (e.g. 7ch or >8ch):
            // split even/odd channels evenly into left/right.
            let left_count = ch.div_ceil(2) as f64;
            let right_count = (ch / 2).max(1) as f64;
            for f in interleaved.chunks_exact(ch) {
                let mut l_sum = 0.0f64;
                let mut r_sum = 0.0f64;
                for (i, &sample) in f.iter().enumerate() {
                    if i % 2 == 0 {
                        l_sum += f64::from(sample);
                    } else {
                        r_sum += f64::from(sample);
                    }
                }
                out.push((l_sum / left_count) as f32);
                out.push((r_sum / right_count) as f32);
            }
        }
    }

    out
}

/// Downmix interleaved multi-channel `f32` audio to mono using ITU-R BS.775-3 surround
/// coefficients (`Lo`/`Ro` folded to `0.5 * (Lo + Ro)`).
///
/// For 1-channel input returns a copy; for 2-channel input computes `0.5 * (L + R)`; for
/// 3..=8-channel surround layouts applies ITU-R BS.775-3 weights (excluding LFE on 5.1/7.1)
/// so center dialogue is preserved cleanly without subwoofer rumble.
#[must_use]
pub fn downmix_bs775_to_mono_f32(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if ch == 1 {
        return interleaved.to_vec();
    }
    if ch == 2 {
        return downmix_to_mono_f32(interleaved, 2);
    }
    if matches!(ch, 3..=6 | 8) {
        let stereo = downmix_bs775_to_stereo_f32(interleaved, channels);
        return downmix_to_mono_f32(&stereo, 2);
    }
    downmix_to_mono_f32(interleaved, channels)
}

// ---------------------------------------------------------------------------
// Stateful Hann-windowed sinc resampler
// ---------------------------------------------------------------------------

/// Stateful streaming mono resampler using Hann-windowed sinc interpolation with
/// anti-aliasing low-pass cutoff and unity DC gain.
///
/// Each output sample `k` is computed purely from its global input position
/// `k * src_rate / dst_rate` and its fixed window of surrounding input samples,
/// so arbitrary chunking produces bit-identical output to single-shot resampling.
#[derive(Debug, Clone)]
pub struct SincResampler {
    src_rate: u32,
    dst_rate: u32,
    half_width: usize,
    cutoff: f64,
    buf: Vec<f64>,
    buf_start: usize,
    in_total: usize,
    out_total: usize,
    flushed: bool,
}

impl SincResampler {
    /// Create a new resampler converting from `src_rate` Hz to `dst_rate` Hz.
    pub fn new(src_rate: u32, dst_rate: u32) -> AudioResult<Self> {
        if src_rate == 0 || dst_rate == 0 {
            return Err(AudioError::InvalidFormat(format!(
                "sample rates must be non-zero (got {src_rate} -> {dst_rate})"
            )));
        }
        let (cutoff, half_width) = if src_rate == dst_rate {
            (1.0, 0)
        } else {
            let cutoff = (f64::from(dst_rate) / f64::from(src_rate)).min(1.0);
            let half = ((SINC_LOBES as f64) / cutoff).ceil() as usize;
            (cutoff, half.clamp(SINC_LOBES, MAX_HALF_WIDTH))
        };
        Ok(Self {
            src_rate,
            dst_rate,
            half_width,
            cutoff,
            buf: Vec::new(),
            buf_start: 0,
            in_total: 0,
            out_total: 0,
            flushed: false,
        })
    }

    /// Create a resampler targeting OpenWhisper's 16 kHz speech rate.
    pub fn to_16khz(src_rate: u32) -> AudioResult<Self> {
        Self::new(src_rate, TARGET_SAMPLE_RATE_HZ)
    }

    /// Source sample rate in Hz.
    #[must_use]
    pub fn src_rate(&self) -> u32 {
        self.src_rate
    }

    /// Destination sample rate in Hz.
    #[must_use]
    pub fn dst_rate(&self) -> u32 {
        self.dst_rate
    }

    /// Total number of input samples accepted so far.
    #[must_use]
    pub fn input_samples(&self) -> usize {
        self.in_total
    }

    /// Total number of output samples emitted so far.
    #[must_use]
    pub fn output_samples(&self) -> usize {
        self.out_total
    }

    /// Reset all internal streaming state while preserving sample rates.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf_start = 0;
        self.in_total = 0;
        self.out_total = 0;
        self.flushed = false;
    }

    /// Push a chunk of mono `f32` samples and return all newly available resampled samples.
    pub fn push_f32(&mut self, samples: &[f32]) -> Vec<f32> {
        if samples.is_empty() {
            return Vec::new();
        }
        if self.src_rate == self.dst_rate {
            self.in_total += samples.len();
            self.out_total += samples.len();
            return samples.to_vec();
        }
        self.buf.reserve(samples.len());
        for &s in samples {
            self.buf
                .push(if s.is_finite() { f64::from(s) } else { 0.0 });
        }
        self.in_total += samples.len();
        let out_f64 = self.emit_ready();
        out_f64.into_iter().map(|v| v as f32).collect()
    }

    /// Flush any trailing buffered samples at end-of-stream and return remaining `f32` samples.
    pub fn flush_f32(&mut self) -> Vec<f32> {
        let out_f64 = self.flush_internal();
        out_f64.into_iter().map(|v| v as f32).collect()
    }

    /// Push a chunk of mono `i16` samples and return newly available resampled `i16` samples.
    pub fn push_i16(&mut self, samples: &[i16]) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }
        if self.src_rate == self.dst_rate {
            self.in_total += samples.len();
            self.out_total += samples.len();
            return samples.to_vec();
        }
        self.buf.reserve(samples.len());
        for &s in samples {
            self.buf.push(f64::from(s));
        }
        self.in_total += samples.len();
        let out_f64 = self.emit_ready();
        out_f64
            .into_iter()
            .map(|v| {
                v.round_ties_even()
                    .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
            })
            .collect()
    }

    /// Flush any trailing buffered samples at end-of-stream and return remaining `i16` samples.
    pub fn flush_i16(&mut self) -> Vec<i16> {
        let out_f64 = self.flush_internal();
        out_f64
            .into_iter()
            .map(|v| {
                v.round_ties_even()
                    .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
            })
            .collect()
    }

    fn emit_ready(&mut self) -> Vec<f64> {
        let half = self.half_width;
        if self.in_total <= half {
            return Vec::new();
        }
        let step = f64::from(self.src_rate) / f64::from(self.dst_rate);
        let limit_pos = (self.in_total - half) as f64;
        let mut stop_k =
            ((limit_pos * f64::from(self.dst_rate)) / f64::from(self.src_rate)).ceil() as usize;

        while stop_k > self.out_total
            && (((stop_k - 1) as f64 * step).floor() as usize) + half >= self.in_total
        {
            stop_k -= 1;
        }
        while ((stop_k as f64 * step).floor() as usize) + half < self.in_total {
            stop_k += 1;
        }

        if stop_k <= self.out_total {
            return Vec::new();
        }

        let out = self.compute_range(self.out_total, stop_k);
        self.out_total = stop_k;

        // Drop input samples that no future output sample can touch.
        let next_min = ((self.out_total as f64 * step).floor() as isize) - (half as isize) + 1;
        let keep_from = next_min.max(0) as usize;
        if keep_from > self.buf_start {
            let drop = (keep_from - self.buf_start).min(self.buf.len());
            self.buf.drain(..drop);
            self.buf_start += drop;
        }
        out
    }

    fn flush_internal(&mut self) -> Vec<f64> {
        if self.flushed || self.in_total == 0 {
            self.flushed = true;
            return Vec::new();
        }
        self.flushed = true;
        if self.src_rate == self.dst_rate {
            return Vec::new();
        }
        let total_out = ((self.in_total as f64) * f64::from(self.dst_rate)
            / f64::from(self.src_rate))
        .round_ties_even() as usize;
        if total_out <= self.out_total {
            return Vec::new();
        }
        let out = self.compute_range(self.out_total, total_out);
        self.out_total = total_out;
        out
    }

    fn compute_range(&self, start_k: usize, stop_k: usize) -> Vec<f64> {
        let count = stop_k.saturating_sub(start_k);
        if count == 0 || self.in_total == 0 {
            return Vec::new();
        }
        let step = f64::from(self.src_rate) / f64::from(self.dst_rate);
        let half = self.half_width as isize;
        let half_f = self.half_width as f64;
        let max_idx = (self.in_total - 1) as isize;
        let buf_start = self.buf_start as isize;

        let mut out = Vec::with_capacity(count);
        for k in start_k..stop_k {
            let pos = (k as f64) * step;
            let center = pos.floor() as isize;

            let mut acc = 0.0_f64;
            let mut weight_sum = 0.0_f64;

            for off in (-half + 1)..=half {
                let idx = center + off;
                let delta = pos - (idx as f64);
                let sinc_arg = delta * self.cutoff;
                let sinc_val = if sinc_arg.abs() < 1e-12 {
                    1.0
                } else {
                    let pi_x = PI * sinc_arg;
                    pi_x.sin() / pi_x
                };
                let hann = 0.5 + 0.5 * (PI * delta / half_f).cos();
                let w = sinc_val * hann;

                let clamped = idx.clamp(0, max_idx);
                let local = (clamped - buf_start) as usize;
                acc += self.buf[local] * w;
                weight_sum += w;
            }

            if weight_sum != 0.0 {
                out.push(acc / weight_sum);
            } else {
                out.push(0.0);
            }
        }
        out
    }
}

/// Resample mono `f32` audio from `src_rate` Hz to `dst_rate` Hz in one call.
pub fn resample_f32(samples: &[f32], src_rate: u32, dst_rate: u32) -> AudioResult<Vec<f32>> {
    let mut resampler = SincResampler::new(src_rate, dst_rate)?;
    let mut out = resampler.push_f32(samples);
    out.extend(resampler.flush_f32());
    Ok(out)
}

/// Resample mono `i16` audio from `src_rate` Hz to `dst_rate` Hz in one call.
pub fn resample_i16(samples: &[i16], src_rate: u32, dst_rate: u32) -> AudioResult<Vec<i16>> {
    let mut resampler = SincResampler::new(src_rate, dst_rate)?;
    let mut out = resampler.push_i16(samples);
    out.extend(resampler.flush_i16());
    Ok(out)
}

/// Resample mono `f32` audio to 16 kHz.
pub fn resample_to_16k_f32(samples: &[f32], src_rate: u32) -> AudioResult<Vec<f32>> {
    resample_f32(samples, src_rate, TARGET_SAMPLE_RATE_HZ)
}

/// Resample mono `i16` audio to 16 kHz.
pub fn resample_to_16k_i16(samples: &[i16], src_rate: u32) -> AudioResult<Vec<i16>> {
    resample_i16(samples, src_rate, TARGET_SAMPLE_RATE_HZ)
}

// ---------------------------------------------------------------------------
// DC offset removal
// ---------------------------------------------------------------------------

/// Remove DC offset from a buffer in place by subtracting its arithmetic mean.
pub fn remove_dc_offset_in_place(samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    let sum: f64 = samples
        .iter()
        .map(|&s| if s.is_finite() { f64::from(s) } else { 0.0 })
        .sum();
    let mean = (sum / (samples.len() as f64)) as f32;
    for sample in samples {
        *sample = if sample.is_finite() {
            *sample - mean
        } else {
            0.0
        };
    }
}

/// Return a copy of `samples` with DC offset removed.
#[must_use]
pub fn remove_dc_offset(samples: &[f32]) -> Vec<f32> {
    let mut out = samples.to_vec();
    remove_dc_offset_in_place(&mut out);
    out
}

/// Single-pole high-pass streaming DC blocker (`y[n] = x[n] - x[n-1] + r * y[n-1]`).
#[derive(Debug, Clone)]
pub struct DcBlocker {
    r: f64,
    prev_in: f64,
    prev_out: f64,
}

impl Default for DcBlocker {
    fn default() -> Self {
        Self::new(0.995)
    }
}

impl DcBlocker {
    /// Create a DC blocker with pole coefficient `r` in `(0.0, 1.0)` (typically `0.995`).
    #[must_use]
    pub fn new(r: f64) -> Self {
        Self {
            r: r.clamp(0.5, 0.9999),
            prev_in: 0.0,
            prev_out: 0.0,
        }
    }

    /// Filter a single sample.
    pub fn process_sample(&mut self, sample: f32) -> f32 {
        let x = if sample.is_finite() {
            f64::from(sample)
        } else {
            0.0
        };
        let y = x - self.prev_in + self.r * self.prev_out;
        self.prev_in = x;
        self.prev_out = y;
        y as f32
    }

    /// Filter a slice in place.
    pub fn process_in_place(&mut self, samples: &mut [f32]) {
        for s in samples {
            *s = self.process_sample(*s);
        }
    }

    /// Reset filter state.
    pub fn reset(&mut self) {
        self.prev_in = 0.0;
        self.prev_out = 0.0;
    }
}

// ---------------------------------------------------------------------------
// RMS / Peak / dBFS loudness calculation & metering
// ---------------------------------------------------------------------------

/// Compute normalized RMS amplitude (`[0.0, 1.0+]`) for `f32` samples.
#[must_use]
pub fn rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0_f64;
    for &s in samples {
        let v = f64::from(s);
        sum += v * v;
    }
    let mean_sq = sum / (samples.len() as f64);
    if mean_sq.is_nan() || mean_sq <= 0.0 {
        return 0.0;
    }
    mean_sq.sqrt() as f32
}

/// Compute normalized RMS amplitude (`[0.0, 1.0]`) for `i16` samples (full scale = `32768.0`).
#[must_use]
pub fn rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum = 0_u64;
    for &s in samples {
        let v = i64::from(s);
        sum = sum.saturating_add((v * v) as u64);
    }
    let mean_sq = (sum as f64) / (samples.len() as f64);
    if mean_sq.is_nan() || mean_sq <= 0.0 {
        return 0.0;
    }
    (mean_sq.sqrt() / 32_768.0) as f32
}

/// Compute peak absolute amplitude for `f32` samples.
#[must_use]
pub fn peak_f32(samples: &[f32]) -> f32 {
    samples
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .map(f32::abs)
        .fold(0.0_f32, f32::max)
}

/// Compute normalized peak absolute amplitude (`[0.0, 1.0]`) for `i16` samples.
#[must_use]
pub fn peak_i16(samples: &[i16]) -> f32 {
    let max_abs = samples
        .iter()
        .map(|&s| i32::from(s).abs())
        .max()
        .unwrap_or(0);
    (max_abs as f32) / 32_768.0
}

/// Convert a linear amplitude (`>= 0`) to dBFS, clamped below at `floor_db`.
#[must_use]
pub fn linear_to_dbfs(amplitude: f64, floor_db: f64) -> f64 {
    if amplitude.is_nan() || amplitude <= 0.0 {
        return floor_db;
    }
    let db = 20.0 * amplitude.log10();
    if db > floor_db { db } else { floor_db }
}

/// RMS level of a block of `f32` samples in dBFS, floored at `LEVEL_HISTOGRAM_MIN_DB` (-120 dBFS).
///
/// Matches `dsp::block_level_db` from the OpenWhisper/FioriVoce reference.
#[must_use]
pub fn block_level_db_f32(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return LEVEL_HISTOGRAM_MIN_DB;
    }
    let mut sum = 0.0_f64;
    for &s in samples {
        let v = f64::from(s);
        sum += v * v;
    }
    let mean_sq = sum / (samples.len() as f64);
    if mean_sq.is_nan() || mean_sq <= 0.0 {
        return LEVEL_HISTOGRAM_MIN_DB;
    }
    let level = 10.0 * mean_sq.log10();
    if level > LEVEL_HISTOGRAM_MIN_DB {
        level
    } else {
        LEVEL_HISTOGRAM_MIN_DB
    }
}

/// RMS level of a block of `i16` samples in dBFS, floored at `LEVEL_HISTOGRAM_MIN_DB` (-120 dBFS).
///
/// Uses an exact `u64` sum of squares to match `dsp/level.cpp`.
#[must_use]
pub fn block_level_db_i16(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return LEVEL_HISTOGRAM_MIN_DB;
    }
    let mut sum = 0_u64;
    for &s in samples {
        let v = i64::from(s);
        sum = sum.saturating_add((v * v) as u64);
    }
    let mean_sq = (sum as f64) / (samples.len() as f64);
    if mean_sq.is_nan() || mean_sq <= 0.0 {
        return LEVEL_HISTOGRAM_MIN_DB;
    }
    let level = 10.0 * mean_sq.log10() - 20.0 * 32_768.0_f64.log10();
    if level > LEVEL_HISTOGRAM_MIN_DB {
        level
    } else {
        LEVEL_HISTOGRAM_MIN_DB
    }
}

/// Map a normalized RMS amplitude (`[0.0, 1.0]`) onto a `[0.0, 1.0]` UI bar height
/// on the `[-60 dBFS, -12 dBFS]` perceptual loudness scale (`uimath/loudness.cpp`).
#[must_use]
pub fn level_to_height(level: f64) -> f64 {
    if level <= 0.0 {
        return 0.0;
    }
    if level.is_nan() {
        return 1.0;
    }
    let db = 20.0 * level.log10();
    let t = (db - LOUDNESS_FLOOR_DB) / (LOUDNESS_CEILING_DB - LOUDNESS_FLOOR_DB);
    t.clamp(0.0, 1.0)
}

/// Snapshot of block loudness metrics for overlays and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessMetrics {
    pub rms: f32,
    pub peak: f32,
    pub rms_dbfs: f64,
    pub peak_dbfs: f64,
    pub normalized_height: f64,
}

impl Default for LoudnessMetrics {
    fn default() -> Self {
        Self {
            rms: 0.0,
            peak: 0.0,
            rms_dbfs: LEVEL_HISTOGRAM_MIN_DB,
            peak_dbfs: LEVEL_HISTOGRAM_MIN_DB,
            normalized_height: 0.0,
        }
    }
}

/// Analyze loudness metrics for a block of `f32` audio.
#[must_use]
pub fn analyze_loudness_f32(samples: &[f32]) -> LoudnessMetrics {
    let rms = rms_f32(samples);
    let peak = peak_f32(samples);
    let rms_dbfs = block_level_db_f32(samples);
    let peak_dbfs = linear_to_dbfs(f64::from(peak), LEVEL_HISTOGRAM_MIN_DB);
    let normalized_height = level_to_height(f64::from(rms));
    LoudnessMetrics {
        rms,
        peak,
        rms_dbfs,
        peak_dbfs,
        normalized_height,
    }
}

/// Analyze loudness metrics for a block of `i16` audio.
#[must_use]
pub fn analyze_loudness_i16(samples: &[i16]) -> LoudnessMetrics {
    let rms = rms_i16(samples);
    let peak = peak_i16(samples);
    let rms_dbfs = block_level_db_i16(samples);
    let peak_dbfs = linear_to_dbfs(f64::from(peak), LEVEL_HISTOGRAM_MIN_DB);
    let normalized_height = level_to_height(f64::from(rms));
    LoudnessMetrics {
        rms,
        peak,
        rms_dbfs,
        peak_dbfs,
        normalized_height,
    }
}

/// Exponentially smoothed RMS level meter matching `AudioRecorder._calculate_and_report_level`.
#[derive(Debug, Clone)]
pub struct LevelMeter {
    smoothing: f64,
    current_level: f64,
}

impl Default for LevelMeter {
    fn default() -> Self {
        Self::new(0.3)
    }
}

impl LevelMeter {
    /// Create a meter with smoothing factor in `[0.0, 1.0)` (default `0.3`).
    #[must_use]
    pub fn new(smoothing: f64) -> Self {
        Self {
            smoothing: smoothing.clamp(0.0, 0.999),
            current_level: 0.0,
        }
    }

    /// Update the smoothed level from a raw RMS amplitude and return the new `[0.0, 1.0]` value.
    pub fn update_rms(&mut self, rms: f64) -> f64 {
        let rms = if rms.is_finite() { rms.max(0.0) } else { 0.0 };
        self.current_level =
            (self.smoothing * self.current_level + (1.0 - self.smoothing) * rms).clamp(0.0, 1.0);
        self.current_level
    }

    /// Update from a block of `f32` samples and return full `LoudnessMetrics` using smoothed height.
    pub fn update_f32(&mut self, samples: &[f32]) -> LoudnessMetrics {
        let mut metrics = analyze_loudness_f32(samples);
        let smoothed = self.update_rms(f64::from(metrics.rms));
        metrics.normalized_height = level_to_height(smoothed);
        metrics
    }

    /// Current smoothed linear level (`[0.0, 1.0]`).
    #[must_use]
    pub fn current_level(&self) -> f64 {
        self.current_level
    }

    /// Current UI loudness height (`[0.0, 1.0]`).
    #[must_use]
    pub fn current_height(&self) -> f64 {
        level_to_height(self.current_level)
    }

    /// Reset to zero.
    pub fn reset(&mut self) {
        self.current_level = 0.0;
    }
}

/// Waveform / voice ribbon bar meter with instant attack, exponential release ballistics,
/// and a rolling 100-sample loudness history (`uimath/voice_ribbon.cpp`).
#[derive(Debug, Clone)]
pub struct VoiceRibbonMeter {
    loudness: f64,
    shown: f64,
    peak: f64,
    slot_peak: f64,
    history: VecDeque<f64>,
    carry: f64,
}

impl Default for VoiceRibbonMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceRibbonMeter {
    /// Create a freshly zeroed ribbon meter.
    #[must_use]
    pub fn new() -> Self {
        let mut history = VecDeque::with_capacity(RIBBON_SAMPLES);
        history.resize(RIBBON_SAMPLES, 0.0);
        Self {
            loudness: 0.0,
            shown: 0.0,
            peak: 0.0,
            slot_peak: 0.0,
            history,
            carry: 0.0,
        }
    }

    /// Reset all state and history to zero.
    pub fn reset(&mut self) {
        self.loudness = 0.0;
        self.shown = 0.0;
        self.peak = 0.0;
        self.slot_peak = 0.0;
        self.history.clear();
        self.history.resize(RIBBON_SAMPLES, 0.0);
        self.carry = 0.0;
    }

    /// Feed a normalized RMS level (`[0.0, 1.0]`). Multiple updates between display frames keep the peak.
    pub fn hear(&mut self, rms_level: f64) {
        self.hear_normalized(level_to_height(rms_level));
    }

    /// Feed the recorder's already mapped height without applying the dB curve twice.
    pub fn hear_normalized(&mut self, level: f64) {
        self.loudness = if level.is_finite() {
            level.clamp(0., 1.)
        } else {
            0.
        };
        if self.loudness > self.peak {
            self.peak = self.loudness;
        }
    }

    /// Advance the meter by `dt` seconds.
    pub fn advance(&mut self, dt: f64) {
        if dt.is_nan() || dt <= 0.0 {
            return;
        }
        let target = self.peak.max(self.loudness);
        self.peak = 0.0;
        if target >= self.shown {
            self.shown = target;
        } else {
            self.shown += (target - self.shown) * (1.0 - (-dt / RIBBON_RELEASE_SECS).exp());
        }
        if self.shown > self.slot_peak {
            self.slot_peak = self.shown;
        }
        self.carry += dt;
        let step = RIBBON_HISTORY_SECS / (RIBBON_SAMPLES as f64);
        while self.carry >= step {
            self.carry -= step;
            self.history.push_back(self.slot_peak);
            self.history.pop_front();
            self.slot_peak = self.shown;
        }
    }

    /// Latest raw mapped loudness height (`[0.0, 1.0]`).
    #[must_use]
    pub fn loudness(&self) -> f64 {
        self.loudness
    }

    /// Current ballistics-smoothed height (`[0.0, 1.0]`).
    #[must_use]
    pub fn shown(&self) -> f64 {
        self.shown
    }

    /// Full rolling history, oldest first (`RIBBON_SAMPLES` values in `[0.0, 1.0]`).
    #[must_use]
    pub fn history(&self) -> Vec<f64> {
        self.history.iter().copied().collect()
    }

    /// The same oldest-first window for renderers that need a frame without
    /// allocating or holding the meter lock during drawing.
    #[must_use]
    pub fn history_samples(&self) -> [f64; RIBBON_SAMPLES] {
        std::array::from_fn(|i| self.history[i])
    }

    /// Downsample the rolling history into `bar_count` evenly spaced bar heights (`[0.0, 1.0]`).
    #[must_use]
    pub fn bars(&self, bar_count: usize) -> Vec<f64> {
        if bar_count == 0 {
            return Vec::new();
        }
        if bar_count == 1 {
            return vec![self.shown];
        }
        let n = self.history.len();
        let mut out = Vec::with_capacity(bar_count);
        for i in 0..bar_count {
            let pos = (i as f64) * ((n - 1) as f64) / ((bar_count - 1) as f64);
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(n - 1);
            let frac = pos - (lo as f64);
            let v = self.history[lo] + (self.history[hi] - self.history[lo]) * frac;
            out.push(v);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Silence trimming & window splitting
// ---------------------------------------------------------------------------

/// Configuration for leading/trailing silence trimming.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceTrimConfig {
    /// Frames below this RMS level (dBFS) are considered silence.
    pub threshold_dbfs: f64,
    /// Analysis frame size in milliseconds.
    pub frame_ms: u32,
    /// Padding (milliseconds) kept before the first active frame and after the last active frame.
    pub pad_ms: u32,
}

impl Default for SilenceTrimConfig {
    fn default() -> Self {
        Self {
            threshold_dbfs: -40.0,
            frame_ms: 20,
            pad_ms: 100,
        }
    }
}

/// Trim leading and trailing silence from mono `f32` audio, preserving `pad_ms` around active audio.
///
/// Returns an empty slice if the entire signal is below `threshold_dbfs`.
#[must_use]
pub fn trim_silence_f32<'a>(
    samples: &'a [f32],
    sample_rate: u32,
    config: &SilenceTrimConfig,
) -> &'a [f32] {
    if samples.is_empty() || sample_rate == 0 {
        return &[];
    }
    let frame_len =
        (((u64::from(sample_rate) * u64::from(config.frame_ms)) / 1000) as usize).max(1);
    let pad_samples = ((u64::from(sample_rate) * u64::from(config.pad_ms)) / 1000) as usize;

    let mut first_active: Option<usize> = None;
    let mut last_active: Option<usize> = None;

    for (idx, chunk) in samples.chunks(frame_len).enumerate() {
        if block_level_db_f32(chunk) >= config.threshold_dbfs {
            let start = idx * frame_len;
            let end = (start + chunk.len()).min(samples.len());
            if first_active.is_none() {
                first_active = Some(start);
            }
            last_active = Some(end);
        }
    }

    match (first_active, last_active) {
        (Some(start), Some(end)) => {
            let trimmed_start = start.saturating_sub(pad_samples);
            let trimmed_end = end.saturating_add(pad_samples).min(samples.len());
            &samples[trimmed_start..trimmed_end]
        }
        _ => &[],
    }
}

/// Trim leading and trailing silence from mono `i16` audio, preserving `pad_ms` around active audio.
///
/// Returns an empty slice if the entire signal is below `threshold_dbfs`.
#[must_use]
pub fn trim_silence_i16<'a>(
    samples: &'a [i16],
    sample_rate: u32,
    config: &SilenceTrimConfig,
) -> &'a [i16] {
    if samples.is_empty() || sample_rate == 0 {
        return &[];
    }
    let frame_len =
        (((u64::from(sample_rate) * u64::from(config.frame_ms)) / 1000) as usize).max(1);
    let pad_samples = ((u64::from(sample_rate) * u64::from(config.pad_ms)) / 1000) as usize;

    let mut first_active: Option<usize> = None;
    let mut last_active: Option<usize> = None;

    for (idx, chunk) in samples.chunks(frame_len).enumerate() {
        if block_level_db_i16(chunk) >= config.threshold_dbfs {
            let start = idx * frame_len;
            let end = (start + chunk.len()).min(samples.len());
            if first_active.is_none() {
                first_active = Some(start);
            }
            last_active = Some(end);
        }
    }

    match (first_active, last_active) {
        (Some(start), Some(end)) => {
            let trimmed_start = start.saturating_sub(pad_samples);
            let trimmed_end = end.saturating_add(pad_samples).min(samples.len());
            &samples[trimmed_start..trimmed_end]
        }
        _ => &[],
    }
}

/// Choose a split point in `[24 s, 30 s)` at the quietest 100 ms block, matching
/// `services/local_asr/audio.py::split_point` and `dsp/window_splitter.cpp`.
#[must_use]
pub fn split_point(audio_16k: &[f32]) -> usize {
    if audio_16k.len() < WINDOW_MAX_SAMPLES {
        return audio_16k.len();
    }
    let block = WINDOW_SPLIT_BLOCK_SAMPLES;
    let blocks = (WINDOW_MAX_SAMPLES - WINDOW_MIN_SAMPLES) / block;
    let mut quietest = 0_usize;
    let mut lowest = f32::INFINITY;

    for b in 0..blocks {
        let start = WINDOW_MIN_SAMPLES + b * block;
        let slice = &audio_16k[start..start + block];
        let mut sum = 0.0_f64;
        for &s in slice {
            let sq = s * s;
            sum += f64::from(sq);
        }
        let energy = (sum / (block as f64)) as f32;
        if b == 0 || (!lowest.is_nan() && (energy.is_nan() || energy < lowest)) {
            quietest = b;
            lowest = energy;
        }
    }
    WINDOW_MIN_SAMPLES + (quietest + 1) * block
}

/// One decoded 16 kHz audio window with its start timestamp in source seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioWindow {
    pub start_secs: f64,
    pub samples: Vec<f32>,
}

/// Incremental 30-second window splitter that cuts at quietest boundaries in `[24s, 30s)`,
/// producing chunk-size-independent windows for streaming/incremental dictation.
#[derive(Debug, Default, Clone)]
pub struct WindowSplitter {
    pending: Vec<f32>,
    offset: usize,
}

impl WindowSplitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push 16 kHz mono `i16` samples and return any completed windows.
    pub fn push_i16(&mut self, samples_16k: &[i16]) -> Vec<AudioWindow> {
        self.pending
            .extend(samples_16k.iter().copied().map(i16_to_f32));
        self.drain_ready()
    }

    /// Push 16 kHz mono `f32` samples and return any completed windows.
    pub fn push_f32(&mut self, samples_16k: &[f32]) -> Vec<AudioWindow> {
        self.pending.extend_from_slice(samples_16k);
        self.drain_ready()
    }

    /// Return the final partial window, if any samples remain.
    pub fn finish(&mut self) -> Option<AudioWindow> {
        if self.pending.is_empty() {
            return None;
        }
        let start_secs = (self.offset as f64) / f64::from(TARGET_SAMPLE_RATE_HZ);
        let samples = std::mem::take(&mut self.pending);
        self.offset += samples.len();
        Some(AudioWindow {
            start_secs,
            samples,
        })
    }

    /// Total number of samples pushed so far.
    #[must_use]
    pub fn total_samples(&self) -> usize {
        self.offset + self.pending.len()
    }

    /// Number of samples already emitted in completed windows.
    #[must_use]
    pub fn emitted_offset(&self) -> usize {
        self.offset
    }

    fn drain_ready(&mut self) -> Vec<AudioWindow> {
        let mut ready = Vec::new();
        let mut consumed = 0_usize;
        while self.pending.len() - consumed >= WINDOW_MAX_SAMPLES {
            let rest = &self.pending[consumed..];
            let end = split_point(rest);
            let start_secs = (self.offset as f64) / f64::from(TARGET_SAMPLE_RATE_HZ);
            ready.push(AudioWindow {
                start_secs,
                samples: rest[..end].to_vec(),
            });
            self.offset += end;
            consumed += end;
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave_f32(freq_hz: f64, sample_rate: u32, duration_secs: f64, amp: f32) -> Vec<f32> {
        let n = (f64::from(sample_rate) * duration_secs).round() as usize;
        (0..n)
            .map(|i| {
                let t = (i as f64) / f64::from(sample_rate);
                amp * (2.0 * PI * freq_hz * t).sin() as f32
            })
            .collect()
    }

    /// Measure dominant frequency via Goertzel/DFT magnitude at target vs neighbors.
    fn dft_magnitude(samples: &[f32], sample_rate: u32, freq_hz: f64) -> f64 {
        let n = samples.len() as f64;
        if n == 0.0 {
            return 0.0;
        }
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (i, &s) in samples.iter().enumerate() {
            let angle = 2.0 * PI * freq_hz * (i as f64) / f64::from(sample_rate);
            re += f64::from(s) * angle.cos();
            im -= f64::from(s) * angle.sin();
        }
        2.0 * (re * re + im * im).sqrt() / n
    }

    #[test]
    fn pcm_conversion_round_trip_and_clamping() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(-1.0), i16::MIN);
        assert_eq!(f32_to_i16(1.0), i16::MAX);
        assert_eq!(f32_to_i16(2.5), i16::MAX);
        assert_eq!(f32_to_i16(-2.5), i16::MIN);
        assert_eq!(f32_to_i16(f32::NAN), 0);
        assert_eq!(f32_to_i16(f32::INFINITY), 0);

        let src = [-32768_i16, -16384, -1, 0, 1, 16384, 32767];
        let as_f32 = pcm_i16_to_f32(&src);
        let back = pcm_f32_to_i16(&as_f32);
        assert_eq!(back, src);

        let bytes = pcm_i16_to_le_bytes(&src);
        assert_eq!(pcm_le_bytes_to_i16(&bytes), src);
    }

    #[test]
    fn downmix_stereo_and_multichannel_to_mono() {
        let stereo_f32 = [1.0_f32, -1.0, 0.5, 0.5, 0.2, 0.8];
        let mono_f32 = downmix_to_mono_f32(&stereo_f32, 2);
        assert_eq!(mono_f32.len(), 3);
        assert!((mono_f32[0] - 0.0).abs() < 1e-6);
        assert!((mono_f32[1] - 0.5).abs() < 1e-6);
        assert!((mono_f32[2] - 0.5).abs() < 1e-6);

        let stereo_i16 = [1000_i16, 3000, -4000, 4000];
        let mono_i16 = downmix_to_mono_i16(&stereo_i16, 2);
        assert_eq!(mono_i16, vec![2000, 0]);
        assert!(downmix_to_mono_f32(&stereo_f32, 0).is_empty());
    }

    #[test]
    fn sinc_resampler_preserves_sine_frequency_amplitude_and_duration() {
        for &(src_rate, freq) in &[(48_000_u32, 440.0_f64), (44_100, 1_000.0), (8_000, 600.0)] {
            let duration = 0.5;
            let input = sine_wave_f32(freq, src_rate, duration, 0.8);
            let output = resample_to_16k_f32(&input, src_rate).expect("resample");

            let expected_len = (duration * f64::from(TARGET_SAMPLE_RATE_HZ)).round() as usize;
            assert!(
                (output.len() as isize - expected_len as isize).abs() <= 1,
                "src_rate={src_rate}: expected ~{expected_len}, got {}",
                output.len()
            );

            // Analyze steady-state interior (skipping tiny edge transient).
            let margin = 64;
            let interior = &output[margin..output.len() - margin];
            let target_mag = dft_magnitude(interior, TARGET_SAMPLE_RATE_HZ, freq);
            let off_mag = dft_magnitude(interior, TARGET_SAMPLE_RATE_HZ, freq + 350.0);

            assert!(
                (target_mag - 0.8).abs() < 0.03,
                "src_rate={src_rate}, freq={freq}: target_mag={target_mag}"
            );
            assert!(
                off_mag < 0.02,
                "src_rate={src_rate}, freq={freq}: off_mag={off_mag}"
            );
        }
    }

    #[test]
    fn sinc_resampler_is_chunk_size_invariant() {
        let input = sine_wave_f32(523.25, 44_100, 0.4, 0.6);
        let one_shot = resample_to_16k_f32(&input, 44_100).expect("one shot");

        let mut streamed = Vec::new();
        let mut rs = SincResampler::to_16khz(44_100).expect("resampler");
        for chunk in input.chunks(317) {
            streamed.extend(rs.push_f32(chunk));
        }
        streamed.extend(rs.flush_f32());

        assert_eq!(one_shot.len(), streamed.len());
        for (a, b) in one_shot.iter().zip(streamed.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn sinc_resampler_suppresses_aliasing_above_nyquist() {
        // 12 kHz tone at 48 kHz is above 16 kHz's 8 kHz Nyquist and must be attenuated.
        let high_tone = sine_wave_f32(12_000.0, 48_000, 0.25, 0.9);
        let down = resample_to_16k_f32(&high_tone, 48_000).expect("resample");
        let interior = &down[64..down.len() - 64];
        let residual_rms = rms_f32(interior);
        assert!(
            residual_rms < 0.05,
            "expected anti-aliasing attenuation, got residual_rms={residual_rms}"
        );
    }

    #[test]
    fn dc_offset_removal_and_streaming_blocker() {
        let mut buf: Vec<f32> = sine_wave_f32(440.0, 16_000, 0.1, 0.5)
            .into_iter()
            .map(|s| s + 0.35)
            .collect();
        remove_dc_offset_in_place(&mut buf);
        let mean: f64 = buf.iter().map(|&s| f64::from(s)).sum::<f64>() / (buf.len() as f64);
        assert!(mean.abs() < 1e-5, "mean was {mean}");

        // Streaming DC blocker should settle a constant offset near zero.
        let mut blocker = DcBlocker::default();
        let mut dc_only = vec![0.4_f32; 4_000];
        blocker.process_in_place(&mut dc_only);
        assert!(
            dc_only.last().unwrap().abs() < 1e-4,
            "tail was {}",
            dc_only.last().unwrap()
        );
    }

    #[test]
    fn loudness_dbfs_and_ribbon_meter_behave_as_expected() {
        assert_eq!(block_level_db_f32(&[]), LEVEL_HISTOGRAM_MIN_DB);
        assert_eq!(block_level_db_i16(&[]), LEVEL_HISTOGRAM_MIN_DB);
        assert_eq!(block_level_db_f32(&[0.0; 128]), LEVEL_HISTOGRAM_MIN_DB);
        assert_eq!(block_level_db_i16(&[0; 128]), LEVEL_HISTOGRAM_MIN_DB);

        // Full-scale square wave is 0 dBFS.
        let full = vec![1.0_f32; 256];
        assert!((block_level_db_f32(&full) - 0.0).abs() < 1e-6);

        // Half amplitude is ~ -6.02 dBFS.
        let half = vec![0.5_f32; 256];
        assert!((block_level_db_f32(&half) - (-6.0206)).abs() < 1e-3);

        // level_to_height maps [-60, -12] dBFS onto [0, 1].
        assert_eq!(level_to_height(0.0), 0.0);
        assert!((level_to_height(0.001) - 0.0).abs() < 1e-6); // -60 dBFS
        assert!((level_to_height(10.0_f64.powf(-36.0 / 20.0)) - 0.5).abs() < 1e-3);
        assert_eq!(level_to_height(0.5), 1.0); // -6 dBFS > -12 ceiling

        let mut ribbon = VoiceRibbonMeter::new();
        ribbon.hear(0.25);
        ribbon.advance(0.05);
        assert!(ribbon.shown() > 0.9);
        ribbon.hear(0.0);
        ribbon.advance(0.12);
        assert!(ribbon.shown() < 0.5);
        assert_eq!(ribbon.history_samples().as_slice(), ribbon.history());
        let bars = ribbon.bars(12);
        assert_eq!(bars.len(), 12);
    }

    #[test]
    fn silence_trimming_preserves_speech_and_padding() {
        let sr = 16_000_u32;
        let mut signal = vec![0.0_f32; sr as usize]; // 1s leading silence
        signal.extend(sine_wave_f32(440.0, sr, 0.5, 0.5)); // 0.5s tone
        signal.extend(vec![0.0_f32; sr as usize]); // 1s trailing silence

        let cfg = SilenceTrimConfig {
            threshold_dbfs: -35.0,
            frame_ms: 20,
            pad_ms: 50,
        };
        let trimmed = trim_silence_f32(&signal, sr, &cfg);
        // Expected length: 0.5s tone + 0.05s pre-pad + 0.05s post-pad = 0.6s = 9600 samples.
        assert!(
            (trimmed.len() as isize - 9_600).abs() <= 320,
            "trimmed len={}",
            trimmed.len()
        );
        assert!(trim_silence_f32(&vec![0.0_f32; 8_000], sr, &cfg).is_empty());
    }

    #[test]
    fn window_splitter_cuts_at_quietest_block_consistently() {
        // Build 32 s of 16 kHz audio: loud everywhere except a silent dip at 26.0s..26.5s.
        let total = 32 * TARGET_SAMPLE_RATE_HZ as usize;
        let mut samples = vec![0.25_f32; total];
        let dip_start = 26 * TARGET_SAMPLE_RATE_HZ as usize;
        let dip_end = dip_start + 8_000;
        for s in &mut samples[dip_start..dip_end] {
            *s = 0.0;
        }

        let cut = split_point(&samples);
        assert_eq!(cut, dip_start + WINDOW_SPLIT_BLOCK_SAMPLES);

        let mut splitter_a = WindowSplitter::new();
        let mut windows_a = splitter_a.push_f32(&samples);
        if let Some(last) = splitter_a.finish() {
            windows_a.push(last);
        }

        let mut splitter_b = WindowSplitter::new();
        let mut windows_b = Vec::new();
        for chunk in samples.chunks(1_024) {
            windows_b.extend(splitter_b.push_f32(chunk));
        }
        if let Some(last) = splitter_b.finish() {
            windows_b.push(last);
        }

        assert_eq!(windows_a.len(), 2);
        assert_eq!(windows_a, windows_b);
        assert_eq!(windows_a[0].start_secs, 0.0);
        assert!((windows_a[1].start_secs - (cut as f64 / 16_000.0)).abs() < 1e-9);
    }
}
