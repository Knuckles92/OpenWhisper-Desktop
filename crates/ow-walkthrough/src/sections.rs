//! Timed screenshot-to-speech section splitting for both PCM16 WAV recordings and
//! timestamped transcript segments/words.
//!
//! Each screenshot closes a section at the moment it was kept. For audio splitting,
//! each cut slides within [`REACH_S`] (0.75 s) to the quietest [`FRAME_S`] (0.1 s)
//! window whenever that window is at most [`QUIET_RATIO`] (0.5) as loud as the cut
//! point itself, so words are not split mid-syllable. Stretches held via "Hold for note"
//! are excised from sections and transcribed separately for the AI write-up.

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, WalkthroughError};

/// How far a cut may move from the moment its screenshot was kept (seconds).
pub const REACH_S: f64 = 0.75;
/// Length of the quietness probe window; windows advance by `width / 2` (seconds).
pub const FRAME_S: f64 = 0.1;
/// A cut only shifts to a window whose energy is at most this fraction of the target window.
pub const QUIET_RATIO: f64 = 0.5;
/// Clips shorter than this hold no words worth sending to ASR (seconds).
pub const MIN_CLIP_S: f64 = 0.25;

/// A `(start_s, end_s)` time stretch in seconds (`end_s` may be `f64::INFINITY`).
pub type Stretch = (f64, f64);

/// One audio clip produced by splitting a walkthrough recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// Path to the written WAV clip, or `None` when shorter than [`MIN_CLIP_S`].
    pub path: Option<PathBuf>,
    /// Clip duration in seconds.
    pub duration_s: f64,
}

/// Decoded 16-bit signed little-endian PCM WAV data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmWav {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved 16-bit PCM samples (`frames * channels`).
    pub samples: Vec<i16>,
}

impl PcmWav {
    /// Number of multi-channel frames.
    #[must_use]
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / usize::from(self.channels)
        }
    }

    /// Total duration in seconds.
    #[must_use]
    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frame_count() as f64 / f64::from(self.sample_rate)
        }
    }
}

/// Read a 16-bit PCM WAV file into memory, preserving channel count and sample rate.
pub fn read_pcm16_wav(path: &Path) -> Result<PcmWav> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    parse_pcm16_wav_bytes(&bytes)
}

/// Parse raw WAV bytes into a [`PcmWav`], validating 16-bit PCM format and complete data.
pub fn parse_pcm16_wav_bytes(bytes: &[u8]) -> Result<PcmWav> {
    let header = pcm_header(Cursor::new(bytes))?;
    let data = &bytes[header.offset..header.offset + header.size];
    Ok(PcmWav {
        sample_rate: header.sample_rate,
        channels: header.channels,
        samples: data
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect(),
    })
}

struct PcmHeader {
    channels: u16,
    sample_rate: u32,
    offset: usize,
    size: usize,
}

// A library scan only needs the chunk boundaries. Never allocate all PCM for
// every draft at startup. Byte decoding and on-disk probing share validation.
fn pcm_header(mut reader: impl Read + Seek) -> Result<PcmHeader> {
    let len = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    let mut header = [0; 12];
    if len < 12
        || reader.read_exact(&mut header).is_err()
        || &header[..4] != b"RIFF"
        || &header[8..] != b"WAVE"
    {
        return Err(WalkthroughError::audio_format("not a valid RIFF/WAVE file"));
    }
    let mut pos = 12u64;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice = None;
    while pos + 8 <= len {
        reader.seek(SeekFrom::Start(pos))?;
        let mut chunk = [0; 8];
        reader.read_exact(&mut chunk)?;
        let chunk_id = &chunk[..4];
        let chunk_size = u64::from(u32::from_le_bytes(chunk[4..].try_into().unwrap()));
        let data_start = pos + 8;
        let data_end = data_start + chunk_size;
        if data_end > len {
            return Err(WalkthroughError::audio_format("The WAV is incomplete"));
        }
        if chunk_id == b"fmt " {
            let mut chunk_data = [0; 16];
            if chunk_size < 16 {
                return Err(WalkthroughError::audio_format("truncated WAV fmt chunk"));
            }
            reader.read_exact(&mut chunk_data)?;
            audio_format = Some(u16::from_le_bytes([chunk_data[0], chunk_data[1]]));
            channels = Some(u16::from_le_bytes([chunk_data[2], chunk_data[3]]));
            sample_rate = Some(u32::from_le_bytes([
                chunk_data[4],
                chunk_data[5],
                chunk_data[6],
                chunk_data[7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([chunk_data[14], chunk_data[15]]));
        } else if chunk_id == b"data" {
            data_slice = Some((data_start as usize, chunk_size as usize));
        }
        // Chunks are 2-byte aligned in RIFF.
        pos = data_end + (chunk_size % 2);
    }

    let fmt =
        audio_format.ok_or_else(|| WalkthroughError::audio_format("missing WAV fmt chunk"))?;
    let channels = channels.unwrap_or(0);
    let sample_rate = sample_rate.unwrap_or(0);
    let bits = bits_per_sample.unwrap_or(0);
    if fmt != 1 && fmt != 0xFFFE {
        return Err(WalkthroughError::audio_format(format!(
            "unsupported WAV format tag {fmt}"
        )));
    }
    if bits != 16 {
        return Err(WalkthroughError::audio_format(format!(
            "expected 16-bit audio, got {bits}-bit"
        )));
    }
    if channels == 0 || sample_rate == 0 {
        return Err(WalkthroughError::audio_format(
            "invalid WAV channel count or sample rate",
        ));
    }

    let (offset, size) =
        data_slice.ok_or_else(|| WalkthroughError::audio_format("missing WAV data chunk"))?;
    if size % (usize::from(channels) * 2) != 0 {
        return Err(WalkthroughError::audio_format("The WAV is incomplete"));
    }
    Ok(PcmHeader {
        sample_rate,
        channels,
        offset,
        size,
    })
}

/// Write a 16-bit PCM WAV file to `path`.
pub fn write_pcm16_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
) -> Result<()> {
    let bytes = encode_pcm16_wav_bytes(sample_rate, channels, samples)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    Ok(())
}

/// Encode 16-bit PCM samples as an in-memory RIFF/WAVE byte buffer.
pub fn encode_pcm16_wav_bytes(sample_rate: u32, channels: u16, samples: &[i16]) -> Result<Vec<u8>> {
    if channels == 0 || sample_rate == 0 {
        return Err(WalkthroughError::audio_format(
            "WAV sample_rate and channels must be non-zero",
        ));
    }
    let data_bytes = samples
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| WalkthroughError::audio_format("WAV payload exceeds 4 GiB"))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| WalkthroughError::audio_format("WAV file exceeds 4 GiB"))?;
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(out)
}

/// Verify that `path` is a complete, non-empty 16-bit PCM WAV file and return
/// `(sample_rate, channels, frame_count)`.
pub fn check_wav_complete(path: &Path) -> Result<(u32, u16, usize)> {
    let wav = pcm_header(File::open(path)?)?;
    let frames = wav.size / (usize::from(wav.channels) * 2);
    if frames == 0 {
        return Err(WalkthroughError::audio_format("The recording is empty"));
    }
    Ok((wav.sample_rate, wav.channels, frames))
}

/// Python-compatible round-half-to-even for non-negative frame counts.
fn round_half_even_usize(value: f64) -> usize {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let floor = value.floor();
    let frac = value - floor;
    let base = floor as usize;
    if frac > 0.5 || (frac == 0.5 && !base.is_multiple_of(2)) {
        base + 1
    } else {
        base
    }
}

/// Compute the frame index where each section ends, one per mark in `marks_s`, never decreasing.
///
/// Mirrors OpenWhisper `services/walkthrough/sections.py::cut_frames`.
#[must_use]
pub fn cut_frames(
    samples: &[i16],
    channels: usize,
    sample_rate: u32,
    marks_s: &[f64],
) -> Vec<usize> {
    if channels == 0 || sample_rate == 0 {
        return vec![0; marks_s.len()];
    }
    let total = samples.len() / channels;
    let rate = f64::from(sample_rate);
    let reach = (REACH_S * rate) as usize;
    let mut cuts = Vec::with_capacity(marks_s.len());
    let mut floor = 0usize;

    for (index, &mark) in marks_s.iter().enumerate() {
        let target = round_half_even_usize(mark * rate).max(floor).min(total);
        let ceiling = if let Some(&next_mark) = marks_s.get(index + 1) {
            round_half_even_usize(next_mark * rate)
                .max(target)
                .min(total)
        } else {
            total
        };
        let low = floor.max(target.saturating_sub(reach));
        let high = ceiling.min(target.saturating_add(reach));
        let cut = quietest_frame(samples, channels, sample_rate, low, high, target);
        cuts.push(cut);
        floor = cut;
    }

    cuts
}

/// Find the middle of the quietest [`FRAME_S`] window inside `[low, high)` (ties broken by
/// proximity to `target`), returning `target` clamped to `[low, high]` when no window is
/// at most [`QUIET_RATIO`] as loud as the window nearest `target`.
#[must_use]
pub fn quietest_frame(
    samples: &[i16],
    channels: usize,
    sample_rate: u32,
    low: usize,
    high: usize,
    target: usize,
) -> usize {
    let width = ((FRAME_S * f64::from(sample_rate)) as usize).max(1);
    let at_target = target.clamp(low, high);
    if high.saturating_sub(low) < width || channels == 0 {
        return at_target;
    }

    let frame_len = high - low;
    let mut sums = Vec::with_capacity(frame_len + 1);
    sums.push(0.0f64);
    let mut acc = 0.0f64;
    for frame in low..high {
        let base = frame * channels;
        let mut frame_power = 0.0f64;
        for ch in 0..channels {
            let s = f64::from(samples[base + ch]);
            frame_power += s * s;
        }
        acc += frame_power;
        sums.push(acc);
    }

    let step = (width / 2).max(1);
    let mut best_energy = f64::INFINITY;
    let mut best_dist = usize::MAX;
    let mut best_middle = at_target;

    let mut target_dist = usize::MAX;
    let mut target_energy = 0.0f64;

    let mut offset = 0usize;
    while offset + width <= frame_len {
        let energy = sums[offset + width] - sums[offset];
        let middle = low + offset + width / 2;
        let dist = middle.abs_diff(target);

        if dist < target_dist {
            target_dist = dist;
            target_energy = energy;
        }

        if energy < best_energy || (energy == best_energy && dist < best_dist) {
            best_energy = energy;
            best_dist = dist;
            best_middle = middle;
        }

        offset += step;
    }

    if best_energy > QUIET_RATIO * target_energy {
        at_target
    } else {
        best_middle
    }
}

/// Subtract ordered non-overlapping `gaps` from `[start, end)`, returning remaining spans in order.
#[must_use]
pub fn without_gaps(start: usize, end: usize, gaps: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = start;
    for &(low, high) in gaps {
        if high <= at || low >= end {
            continue;
        }
        if low > at {
            spans.push((at, low));
        }
        at = at.max(high);
    }
    if at < end {
        spans.push((at, end));
    }
    spans
}

fn stretches_to_frames(
    stretches_s: &[Stretch],
    sample_rate: u32,
    total_frames: usize,
) -> Vec<(usize, usize)> {
    let rate = f64::from(sample_rate);
    let to_frame = |seconds: f64| -> usize {
        if seconds.is_infinite() && seconds.is_sign_positive() {
            total_frames
        } else if !seconds.is_finite() || seconds <= 0.0 {
            0
        } else {
            round_half_even_usize(seconds * rate).min(total_frames)
        }
    };
    stretches_s
        .iter()
        .map(|&(start, end)| (to_frame(start), to_frame(end)))
        .collect()
}

fn write_clip_spans(wav: &PcmWav, spans: &[(usize, usize)], path: PathBuf) -> Result<Clip> {
    let channels = usize::from(wav.channels);
    let total_frames: usize = spans.iter().map(|&(s, e)| e.saturating_sub(s)).sum();
    let duration_s = total_frames as f64 / f64::from(wav.sample_rate);
    if duration_s < MIN_CLIP_S {
        return Ok(Clip {
            path: None,
            duration_s,
        });
    }
    let mut out_samples = Vec::with_capacity(total_frames * channels);
    for &(start, end) in spans {
        if end > start {
            out_samples.extend_from_slice(&wav.samples[start * channels..end * channels]);
        }
    }
    write_pcm16_wav(&path, wav.sample_rate, wav.channels, &out_samples)?;
    Ok(Clip {
        path: Some(path),
        duration_s,
    })
}

/// Split `wav_path` into `marks_s.len() + 1` section clips (`section-1.wav`, ...), omitting
/// held-note stretches in `leave_out_s`.
pub fn split_recording(
    wav_path: &Path,
    marks_s: &[f64],
    out_dir: &Path,
    leave_out_s: &[Stretch],
) -> Result<Vec<Clip>> {
    let wav = read_pcm16_wav(wav_path)?;
    let frames = wav.frame_count();
    let gaps = stretches_to_frames(leave_out_s, wav.sample_rate, frames);
    let cuts = cut_frames(
        &wav.samples,
        usize::from(wav.channels),
        wav.sample_rate,
        marks_s,
    );

    let mut edges = Vec::with_capacity(cuts.len() + 2);
    edges.push(0);
    edges.extend_from_slice(&cuts);
    edges.push(frames);

    let mut clips = Vec::with_capacity(edges.len() - 1);
    for (index, window) in edges.windows(2).enumerate() {
        let spans = without_gaps(window[0], window[1], &gaps);
        let path = out_dir.join(format!("section-{}.wav", index + 1));
        clips.push(write_clip_spans(&wav, &spans, path)?);
    }
    Ok(clips)
}

/// Cut each `(start_s, end_s)` stretch in `stretches_s` into `note-1.wav`, `note-2.wav`, ...
pub fn clip_stretches(
    wav_path: &Path,
    stretches_s: &[Stretch],
    out_dir: &Path,
) -> Result<Vec<Clip>> {
    let wav = read_pcm16_wav(wav_path)?;
    let spans = stretches_to_frames(stretches_s, wav.sample_rate, wav.frame_count());
    let mut clips = Vec::with_capacity(spans.len());
    for (index, span) in spans.into_iter().enumerate() {
        let path = out_dir.join(format!("note-{}.wav", index + 1));
        clips.push(write_clip_spans(&wav, &[span], path)?);
    }
    Ok(clips)
}

// ---------------------------------------------------------------------------
// Timestamped Transcript Segment / Word Alignment
// ---------------------------------------------------------------------------

/// A single word with start/end timestamps in seconds from an ASR engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub word: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// A timed transcript segment, optionally carrying finer-grained word timestamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
    #[serde(default)]
    pub words: Vec<TranscriptWord>,
}

/// Result of aligning timestamped transcript segments/words against walkthrough cuts and notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignedTranscript {
    /// Section texts in board order (`sections.len()` entries).
    pub section_texts: Vec<String>,
    /// Extracted held-note texts paired with the board section index where each note began.
    pub notes: Vec<(usize, String)>,
}

/// Keep the recording clock intact for playback without copying private
/// instructions for the writer into the History recording.
pub fn silence_held_notes(samples: &mut [i16], rate: u32, notes: &[Stretch]) {
    for (begin, end) in stretches_to_frames(notes, rate, samples.len()) {
        if begin < end {
            samples[begin..end].fill(0);
        }
    }
}

/// Decode held notes separately from public narration. Retain the same
/// cuts and minimum clip length as the file splitter without creating a WAV
/// per step. Models with no word timestamps must not leak notes into exports.
pub fn decode_with_notes<E>(
    samples: &[i16],
    rate: u32,
    marks: &[f64],
    notes: &[Stretch],
    decode: impl FnMut(&[f32]) -> std::result::Result<String, E>,
) -> std::result::Result<AlignedTranscript, E> {
    decode_with_progress(samples, rate, marks, notes, |_| Ok(()), decode)
}

pub fn decode_with_progress<E>(
    samples: &[i16],
    rate: u32,
    marks: &[f64],
    notes: &[Stretch],
    mut before_each: impl FnMut(usize) -> std::result::Result<(), E>,
    mut decode: impl FnMut(&[f32]) -> std::result::Result<String, E>,
) -> std::result::Result<AlignedTranscript, E> {
    let gaps = stretches_to_frames(notes, rate, samples.len());
    let mut clip = Vec::new();
    let mut index = 0;
    let mut read = |spans: &[(usize, usize)]| {
        index += 1;
        before_each(index)?;
        clip.clear();
        for &(start, end) in spans {
            clip.extend(samples[start..end].iter().map(|&s| f32::from(s) / 32768.0));
        }
        if (clip.len() as f64) < MIN_CLIP_S * f64::from(rate) {
            Ok(String::new())
        } else {
            decode(&clip)
        }
    };
    let mut section_texts = Vec::with_capacity(marks.len() + 1);
    let mut start = 0;
    for end in cut_frames(samples, 1, rate, marks)
        .into_iter()
        .chain([samples.len()])
    {
        section_texts.push(read(&without_gaps(start, end, &gaps))?);
        start = end;
    }
    let mut held = Vec::new();
    for (&(at, _), gap) in notes.iter().zip(gaps) {
        let text = read(&[gap])?;
        if !text.trim().is_empty() {
            held.push((piece_for_time(marks, at), text.trim().to_owned()));
        }
    }
    Ok(AlignedTranscript {
        section_texts,
        notes: held,
    })
}

/// Binary-search right (`bisect.bisect_right`): count of cuts `<= at_s`.
#[must_use]
pub fn piece_for_time(cuts_s: &[f64], at_s: f64) -> usize {
    cuts_s.partition_point(|&cut| cut <= at_s)
}

fn note_index_at(notes_s: &[Stretch], at_s: f64) -> Option<usize> {
    notes_s
        .iter()
        .position(|&(start, end)| at_s >= start && at_s < end)
}

/// Align timestamped transcript segments/words against storyboard cuts, section piece mappings,
/// and held-note stretches.
///
/// Words (when present on a segment) are assigned by midpoint `(start_s + end_s) / 2.0`;
/// segments without word timestamps are assigned by segment midpoint (or split proportionally
/// across cuts when spanning multiple sections). Any speech whose midpoint falls inside a
/// `notes_s` stretch is routed to `notes` instead of `section_texts`.
#[must_use]
pub fn split_transcript_by_storyboard(
    segments: &[TranscriptSegment],
    cuts_s: &[f64],
    sections: &[Vec<usize>],
    notes_s: &[Stretch],
) -> AlignedTranscript {
    let piece_count = cuts_s.len() + 1;
    let mut piece_tokens: Vec<Vec<String>> = vec![Vec::new(); piece_count];
    let mut note_tokens: Vec<Vec<String>> = vec![Vec::new(); notes_s.len()];

    for segment in segments {
        if !segment.words.is_empty() {
            for w in &segment.words {
                let token = w.word.trim();
                if token.is_empty() {
                    continue;
                }
                let mid = 0.5 * (w.start_s + w.end_s);
                if let Some(note_idx) = note_index_at(notes_s, mid) {
                    note_tokens[note_idx].push(token.to_owned());
                } else {
                    let piece = piece_for_time(cuts_s, mid).min(piece_count - 1);
                    piece_tokens[piece].push(token.to_owned());
                }
            }
        } else {
            let trimmed = segment.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let words: Vec<&str> = trimmed.split_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            let span = (segment.end_s - segment.start_s).max(0.0);
            if span <= 1e-6 || words.len() == 1 {
                let mid = 0.5 * (segment.start_s + segment.end_s);
                if let Some(note_idx) = note_index_at(notes_s, mid) {
                    note_tokens[note_idx].push(trimmed.to_owned());
                } else {
                    let piece = piece_for_time(cuts_s, mid).min(piece_count - 1);
                    piece_tokens[piece].push(trimmed.to_owned());
                }
            } else {
                // Distribute words evenly across the segment's [start_s, end_s] span so a long
                // segment crossing a screenshot cut or held note splits cleanly.
                let n = words.len() as f64;
                for (idx, token) in words.into_iter().enumerate() {
                    let mid = segment.start_s + ((idx as f64 + 0.5) / n) * span;
                    if let Some(note_idx) = note_index_at(notes_s, mid) {
                        note_tokens[note_idx].push(token.to_owned());
                    } else {
                        let piece = piece_for_time(cuts_s, mid).min(piece_count - 1);
                        piece_tokens[piece].push(token.to_owned());
                    }
                }
            }
        }
    }

    let piece_strings: Vec<String> = piece_tokens
        .into_iter()
        .map(|tokens| tokens.join(" "))
        .collect();

    let section_texts = sections
        .iter()
        .map(|pieces| {
            pieces
                .iter()
                .filter_map(|&p| piece_strings.get(p))
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    let section_at = |at_s: f64| -> usize {
        let piece = piece_for_time(cuts_s, at_s);
        sections
            .iter()
            .position(|pieces| pieces.contains(&piece))
            .unwrap_or(0)
    };

    let mut notes = Vec::new();
    for (idx, tokens) in note_tokens.into_iter().enumerate() {
        let text = tokens.join(" ");
        if !text.is_empty() {
            let start = notes_s[idx].0;
            notes.push((section_at(start), text));
        }
    }

    AlignedTranscript {
        section_texts,
        notes,
    }
}

/// Convenience wrapper for splitting timestamped transcript segments by chronological shot timestamps.
#[must_use]
pub fn split_transcript_by_marks(
    segments: &[TranscriptSegment],
    marks_s: &[f64],
    notes_s: &[Stretch],
) -> AlignedTranscript {
    let sections: Vec<Vec<usize>> = (0..=marks_s.len()).map(|i| vec![i]).collect();
    split_transcript_by_storyboard(segments, marks_s, &sections, notes_s)
}
