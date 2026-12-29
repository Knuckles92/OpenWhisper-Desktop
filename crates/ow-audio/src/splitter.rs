//! Upload-size audio chunk splitting, silence search, moving-average smoothing, and
//! transcript joining (`services/audio_processor.py`, A05-28 & A05-51).

use std::fs;
use std::path::{Path, PathBuf};

use crate::dsp::downmix_to_mono_i16;
use crate::error::{AudioError, AudioResult};
use crate::wav::{read_wav_i16, write_wav_pcm16};

/// Standard PCM WAV header size in bytes.
pub const WAV_HEADER_BYTES: usize = 44;

/// Default maximum upload chunk size in MiB (`config.MAX_FILE_SIZE_MB = 23`).
pub const DEFAULT_MAX_FILE_SIZE_MB: f64 = 23.0;

/// Default overlap duration between consecutive upload chunks in seconds (`config.OVERLAP_DURATION_SEC = 2.0`).
pub const DEFAULT_OVERLAP_SECS: f64 = 2.0;

/// Default minimum chunk duration in seconds before searching for a silence boundary (`config.MIN_CHUNK_DURATION_SEC = 30`).
pub const DEFAULT_MIN_CHUNK_SECS: f64 = 30.0;

/// Default silence run length in seconds required for a clean split point (`config.SILENCE_DURATION_SEC = 0.5`).
pub const DEFAULT_SILENCE_SECS: f64 = 0.5;

/// Default normalized amplitude threshold below which smoothed audio counts as silence.
pub const DEFAULT_SILENCE_THRESHOLD: f32 = 0.01;

/// Configuration bounds governing silence-aware upload splitting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitLimits {
    pub max_file_size_mb: f64,
    pub overlap_s: f64,
    pub min_chunk_s: f64,
    pub silence_s: f64,
    pub silence_threshold: f32,
}

impl Default for SplitLimits {
    fn default() -> Self {
        Self {
            max_file_size_mb: DEFAULT_MAX_FILE_SIZE_MB,
            overlap_s: DEFAULT_OVERLAP_SECS,
            min_chunk_s: DEFAULT_MIN_CHUNK_SECS,
            silence_s: DEFAULT_SILENCE_SECS,
            silence_threshold: DEFAULT_SILENCE_THRESHOLD,
        }
    }
}

/// Exact `f64` reference convolution `np.convolve(samples, ones(window) / window, mode="same")`
/// for `0 < window <= samples.len()`.
#[must_use]
pub fn convolve_same_f64(samples: &[f32], window: usize) -> Vec<f64> {
    let n = samples.len();
    if n == 0 || window == 0 {
        return Vec::new();
    }
    if window == 1 {
        return samples.iter().map(|&s| f64::from(s)).collect();
    }
    let left = window / 2;
    let right = window - 1 - left;
    let inv = 1.0 / (window as f64);
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let lo = k.saturating_sub(left);
        let hi = (k + right + 1).min(n);
        let mut sum = 0.0_f64;
        for &s in &samples[lo..hi] {
            sum += f64::from(s);
        }
        out.push(sum * inv);
    }
    out
}

/// Fast `O(N)` moving average matching `services/audio_processor.py::_moving_average`
/// and agreeing with `np.convolve(..., mode="same")` within `3e-8` across all window sizes.
#[must_use]
pub fn moving_average(samples: &[f32], window: usize) -> Vec<f32> {
    let n = samples.len();
    if n == 0 || window <= 1 {
        return samples.to_vec();
    }
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0_f64);
    let mut acc = 0.0_f64;
    for &s in samples {
        acc += f64::from(s);
        prefix.push(acc);
    }
    let left = window / 2;
    let right = window - 1 - left;
    let inv = 1.0 / (window as f64);
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let lo = k.saturating_sub(left);
        let hi = (k + right + 1).min(n);
        out.push(((prefix[hi] - prefix[lo]) * inv) as f32);
    }
    out
}

/// Compute `(max_samples, overlap_samples)` for a mono PCM16 WAV upload chunk
/// (`services/audio_processor.py::AudioProcessor._chunk_limits`).
pub fn chunk_limits(sample_rate: u32, limits: &SplitLimits) -> AudioResult<(usize, usize)> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidFormat(
            "Invalid audio sample rate".to_owned(),
        ));
    }
    let max_bytes = (limits.max_file_size_mb * 1024.0 * 1024.0).floor() as isize;
    let pcm_bytes = max_bytes - (WAV_HEADER_BYTES as isize);
    let max_samples = pcm_bytes / 2;
    if max_samples <= 0 {
        return Err(AudioError::InvalidFormat(
            "Upload size limit is too small for a WAV file".to_owned(),
        ));
    }
    let max_samples = max_samples as usize;
    let raw_overlap = if limits.overlap_s <= 0.0 {
        0
    } else {
        (limits.overlap_s * f64::from(sample_rate)).floor() as usize
    };
    let overlap_samples = raw_overlap.min(max_samples / 4);
    Ok((max_samples, overlap_samples))
}

/// Compute time-based split offsets for previewing chunk counts without decoding audio
/// (`services/audio_processor.py::AudioProcessor._generate_time_based_splits`).
pub fn generate_time_based_splits(
    total_samples: usize,
    sample_rate: u32,
    limits: &SplitLimits,
) -> AudioResult<Vec<usize>> {
    let (max_samples, overlap_samples) = chunk_limits(sample_rate, limits)?;
    if total_samples <= max_samples {
        return Ok(Vec::new());
    }
    let step = max_samples.saturating_sub(overlap_samples).max(1);
    let mut splits = Vec::new();
    let mut pos = 0_usize;
    while pos + max_samples < total_samples {
        let split = pos + step;
        splits.push(split);
        pos = split;
    }
    Ok(splits)
}

/// Search backwards in `[start, end)` in 100 ms steps for the latest continuous silence run
/// of length `silence_samples` below `threshold` (`_find_best_silence`).
#[must_use]
pub fn find_best_silence(
    smooth: &[f32],
    start: usize,
    end: usize,
    silence_samples: usize,
    sample_rate: u32,
    threshold: f32,
) -> Option<usize> {
    let clamped_end = end.min(smooth.len());
    if start >= clamped_end || silence_samples == 0 || sample_rate == 0 {
        return None;
    }
    if clamped_end - start < silence_samples {
        return None;
    }
    let step = ((0.1 * f64::from(sample_rate)).floor() as usize).max(1);
    let mut pos = clamped_end - silence_samples;
    loop {
        if smooth[pos..pos + silence_samples]
            .iter()
            .all(|&v| v < threshold)
        {
            return Some(pos + silence_samples / 2);
        }
        if pos < start + step {
            break;
        }
        pos -= step;
    }
    // Check exact `start` boundary if stepping missed it.
    if pos != start
        && smooth[start..start + silence_samples]
            .iter()
            .all(|&v| v < threshold)
    {
        return Some(start + silence_samples / 2);
    }
    None
}

/// Choose the cut index inside one upload window `samples` (with carried `prefix` and `overlap`)
/// (`services/audio_processor.py::AudioProcessor._chunk_boundary`).
#[must_use]
pub fn chunk_boundary(
    samples: &[i16],
    sample_rate: u32,
    prefix: usize,
    overlap: usize,
    limits: &SplitLimits,
) -> usize {
    let window_len = samples.len();
    if window_len == 0 {
        return 0;
    }
    let fallback = window_len
        .saturating_sub(overlap)
        .max(prefix.saturating_add(1))
        .min(window_len);
    let end_search = window_len.saturating_sub(overlap);
    let min_chunk = (limits.min_chunk_s * f64::from(sample_rate)).floor() as usize;
    let start_search = min_chunk.max(prefix).saturating_add(1);
    let silence_samples = ((limits.silence_s * f64::from(sample_rate)).floor() as usize).max(1);

    if start_search >= end_search || end_search - start_search < silence_samples {
        return fallback;
    }

    let abs_norm: Vec<f32> = samples
        .iter()
        .map(|&s| (f32::from(s)).abs() / 32_768.0)
        .collect();
    let ma_window = ((0.1 * f64::from(sample_rate)).floor() as usize).max(1);
    let smooth = moving_average(&abs_norm, ma_window);

    find_best_silence(
        &smooth,
        start_search,
        end_search,
        silence_samples,
        sample_rate,
        limits.silence_threshold,
    )
    .unwrap_or(fallback)
}

/// Find all silence-aware split sample offsets across a full mono PCM16 signal
/// (`services/audio_processor.py::AudioProcessor._find_split_points`).
pub fn find_split_points(
    samples: &[i16],
    sample_rate: u32,
    limits: &SplitLimits,
) -> AudioResult<Vec<usize>> {
    let (max_samples, overlap) = chunk_limits(sample_rate, limits)?;
    if samples.len() <= max_samples {
        return Ok(Vec::new());
    }
    let mut splits = Vec::new();
    let mut pos = 0_usize;
    let mut prefix = 0_usize;
    while samples.len() - pos > max_samples {
        let window = &samples[pos..pos + max_samples];
        let cut = chunk_boundary(window, sample_rate, prefix, overlap, limits);
        let step = cut.max(prefix.saturating_add(1)).min(max_samples);
        let split = pos + step;
        splits.push(split);
        pos = split;
        prefix = overlap.min(samples.len().saturating_sub(pos));
    }
    Ok(splits)
}

/// Split a PCM16 WAV file into mono PCM16 upload chunks `chunk_000.wav`, `chunk_001.wav`, ...
/// inside `out_dir`, bounded by `limits` (`services/audio_processor.py::split_audio_file`).
pub fn split_audio_file(
    wav_path: &Path,
    out_dir: &Path,
    limits: &SplitLimits,
) -> AudioResult<Vec<PathBuf>> {
    let wav = read_wav_i16(wav_path)?;
    let mono = if wav.channels == 1 {
        wav.samples
    } else {
        downmix_to_mono_i16(&wav.samples, wav.channels)
    };
    let (max_samples, overlap) = chunk_limits(wav.sample_rate, limits)?;
    fs::create_dir_all(out_dir)?;

    let mut paths = Vec::new();
    if mono.len() <= max_samples {
        let chunk_path = out_dir.join("chunk_000.wav");
        write_wav_pcm16(&chunk_path, &mono, wav.sample_rate, 1)?;
        paths.push(chunk_path);
        return Ok(paths);
    }

    let mut pos = 0_usize;
    let mut prefix = 0_usize;
    let mut chunk_idx = 0_usize;
    while mono.len() - pos > max_samples {
        let window = &mono[pos..pos + max_samples];
        let cut = chunk_boundary(window, wav.sample_rate, prefix, overlap, limits);
        let step = cut.max(prefix.saturating_add(1)).min(max_samples);
        let chunk_end = (pos + step + overlap)
            .min(pos + max_samples)
            .min(mono.len());
        let chunk_path = out_dir.join(format!("chunk_{chunk_idx:03}.wav"));
        write_wav_pcm16(&chunk_path, &mono[pos..chunk_end], wav.sample_rate, 1)?;
        paths.push(chunk_path);
        pos += step;
        prefix = overlap.min(mono.len().saturating_sub(pos));
        chunk_idx += 1;
    }

    if pos < mono.len() {
        let chunk_path = out_dir.join(format!("chunk_{chunk_idx:03}.wav"));
        write_wav_pcm16(&chunk_path, &mono[pos..], wav.sample_rate, 1)?;
        paths.push(chunk_path);
    }

    Ok(paths)
}

/// Join non-blank chunk transcription strings with single spaces
/// (`services/audio_processor.py::AudioProcessor.combine_transcriptions`).
#[must_use]
pub fn combine_transcriptions<S: AsRef<str>>(texts: &[S]) -> String {
    texts
        .iter()
        .map(|s| s.as_ref().trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
