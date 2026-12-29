//! WAV I/O (16 kHz mono PCM16 and general PCM/float decoding) plus OpenWhisper
//! RIFF/WAVE origination metadata (`LIST INFO` + Broadcast Wave `bext`) and
//! optional JSON sidecar handling matching `services/audio/wav_metadata.py`.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::dsp::{
    TARGET_SAMPLE_RATE_HZ, downmix_to_mono_f32, downmix_to_mono_i16, f32_to_i16, i16_to_f32,
    pcm_f32_to_i16, pcm_i16_to_f32, resample_to_16k_f32, resample_to_16k_i16,
};
use crate::error::{AudioError, AudioResult};

/// Default Broadcast Wave `bext` originator tag.
pub const ORIGINATOR: &str = "OpenWhisper";

/// Default RIFF `LIST INFO` `ISFT` software tag.
pub const SOFTWARE: &str = "OpenWhisper";

/// Fixed payload size of a Broadcast Wave `bext` chunk (EBU Tech 3285).
pub const BEXT_SIZE: usize = 602;

/// Maximum RIFF chunk payload size representable in an unsigned 32-bit field.
pub const MAX_RIFF_SIZE: u64 = 0xFFFF_FFFF;

const BEXT_ORIGINATOR_OFFSET: usize = 256;
const BEXT_ORIGINATOR_LEN: usize = 32;
const BEXT_DATE_OFFSET: usize = 320;
const BEXT_TIME_OFFSET: usize = 330;
const BEXT_TIME_END: usize = 338;
const FORMAT_SEARCH_CHUNKS: usize = 16;
const WAVE_FORMAT_PCM: u16 = 1;

// ---------------------------------------------------------------------------
// Basic WAV types & I/O
// ---------------------------------------------------------------------------

/// Decoded PCM16 WAV audio buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

/// Summary of a WAV file header probed without decoding sample data.
#[derive(Debug, Clone, PartialEq)]
pub struct WavHeaderInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub num_frames: u64,
    pub duration_secs: f64,
    pub is_mono_pcm16: bool,
}

/// Origination metadata written into `LIST INFO` (`ICRD`, `ISFT`) and `bext` chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WavOrigination {
    /// Creation date formatted as `YYYY-MM-DD`.
    pub date: String,
    /// Creation time formatted as `HH:MM:SS`.
    pub time: String,
    /// Originator name (truncated to 32 ASCII bytes in `bext`).
    pub originator: String,
    /// Software name written to `LIST INFO` `ISFT`.
    pub software: String,
}

impl WavOrigination {
    /// Capture current local date/time with OpenWhisper's default originator/software tags.
    #[must_use]
    pub fn now() -> Self {
        Self::from_datetime(Local::now())
    }

    /// Build origination metadata from a specific local timestamp.
    #[must_use]
    pub fn from_datetime(when: DateTime<Local>) -> Self {
        Self {
            date: when.format("%Y-%m-%d").to_string(),
            time: when.format("%H:%M:%S").to_string(),
            originator: ORIGINATOR.to_owned(),
            software: SOFTWARE.to_owned(),
        }
    }

    /// Build origination metadata with explicit `YYYY-MM-DD` and `HH:MM:SS` strings.
    #[must_use]
    pub fn with_date_time(date: impl Into<String>, time: impl Into<String>) -> Self {
        Self {
            date: date.into(),
            time: time.into(),
            originator: ORIGINATOR.to_owned(),
            software: SOFTWARE.to_owned(),
        }
    }
}

/// Optional JSON sidecar metadata stored alongside a WAV recording when rich
/// application metadata is desired beyond standard RIFF tags.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WavSidecarMetadata {
    pub originator: String,
    pub software: String,
    pub created_at: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
}

/// Probe a WAV header without reading sample data.
pub fn probe_wav_header(path: &Path) -> AudioResult<WavHeaderInfo> {
    let reader = hound::WavReader::open(path).map_err(|e| AudioError::Wav(e.to_string()))?;
    let spec = reader.spec();
    let channels = spec.channels;
    let sample_rate = spec.sample_rate;
    if sample_rate == 0 || channels == 0 {
        return Err(AudioError::InvalidFormat(
            "WAV header has zero sample rate or channel count".to_owned(),
        ));
    }
    let total_samples = u64::from(reader.len());
    let num_frames = total_samples / u64::from(channels);
    let duration_secs = (num_frames as f64) / f64::from(sample_rate);
    let is_mono_16 = spec.sample_format == hound::SampleFormat::Int
        && spec.channels == 1
        && spec.bits_per_sample == 16;

    Ok(WavHeaderInfo {
        sample_rate,
        channels,
        bits_per_sample: spec.bits_per_sample,
        num_frames,
        duration_secs,
        is_mono_pcm16: is_mono_16,
    })
}

/// Read a WAV file into interleaved `i16` samples (converting 8/16/24/32-bit int or 32-bit float).
pub fn read_wav_i16(path: &Path) -> AudioResult<WavAudio> {
    let mut reader = hound::WavReader::open(path).map_err(|e| AudioError::Wav(e.to_string()))?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err(AudioError::InvalidFormat(
            "WAV file has zero sample rate or channel count".to_owned(),
        ));
    }

    let samples: Vec<i16> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .map(|r| r.map(f32_to_i16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        (hound::SampleFormat::Int, 8) => reader
            .samples::<i8>()
            .map(|r| r.map(|v| i16::from(v) << 8))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        (hound::SampleFormat::Int, 24) => reader
            .samples::<i32>()
            .map(|r| r.map(|v| (v >> 8).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        (hound::SampleFormat::Int, 32) => reader
            .samples::<i32>()
            .map(|r| r.map(|v| (v >> 16).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        (fmt, bits) => {
            return Err(AudioError::InvalidFormat(format!(
                "unsupported WAV format {fmt:?} with {bits} bits/sample"
            )));
        }
    };

    Ok(WavAudio {
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        samples,
    })
}

/// Read any supported WAV file, downmix to mono, and resample to 16 kHz `i16` PCM.
pub fn read_wav_as_16k_mono_i16(path: &Path) -> AudioResult<Vec<i16>> {
    let audio = read_wav_i16(path)?;
    let mono = downmix_to_mono_i16(&audio.samples, audio.channels);
    resample_to_16k_i16(&mono, audio.sample_rate)
}

/// Read any supported WAV file, downmix to mono, and resample to 16 kHz `f32` PCM.
pub fn read_wav_as_16k_mono_f32(path: &Path) -> AudioResult<Vec<f32>> {
    let mut reader = hound::WavReader::open(path).map_err(|e| AudioError::Wav(e.to_string()))?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err(AudioError::InvalidFormat(
            "WAV file has zero sample rate or channel count".to_owned(),
        ));
    }

    let interleaved_f32: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioError::Wav(e.to_string()))?,
        hound::SampleFormat::Int => {
            drop(reader);
            let audio = read_wav_i16(path)?;
            pcm_i16_to_f32(&audio.samples)
        }
    };

    let mono = downmix_to_mono_f32(&interleaved_f32, spec.channels);
    resample_to_16k_f32(&mono, spec.sample_rate)
}

/// Write PCM16 samples to a WAV file at the specified `sample_rate` and `channels`.
pub fn write_wav_pcm16(
    path: &Path,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
) -> AudioResult<()> {
    if sample_rate == 0 || channels == 0 {
        return Err(AudioError::InvalidFormat(
            "sample rate and channels must be non-zero".to_owned(),
        ));
    }
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer =
        hound::WavWriter::create(path, spec).map_err(|e| AudioError::Wav(e.to_string()))?;
    for &sample in samples {
        writer
            .write_sample(sample)
            .map_err(|e| AudioError::Wav(e.to_string()))?;
    }
    writer
        .finalize()
        .map_err(|e| AudioError::Wav(e.to_string()))?;
    Ok(())
}

/// Write 16 kHz mono PCM16 samples to a WAV file.
pub fn write_wav_16k_mono_i16(path: &Path, samples: &[i16]) -> AudioResult<()> {
    write_wav_pcm16(path, samples, TARGET_SAMPLE_RATE_HZ, 1)
}

/// Write 16 kHz mono normalized `f32` samples to a PCM16 WAV file.
pub fn write_wav_16k_mono_f32(path: &Path, samples: &[f32]) -> AudioResult<()> {
    let pcm = pcm_f32_to_i16(samples);
    write_wav_16k_mono_i16(path, &pcm)
}

/// Atomically write a PCM16 WAV file, stamp OpenWhisper origination metadata
/// (`LIST INFO` + `bext`), fsync, and rename into place.
///
/// Matches A05-17: if origination stamping fails, the warning is logged and the
/// valid untagged WAV is still preserved.
pub fn write_wav_atomic_with_origination(
    path: &Path,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
    origination: Option<&WavOrigination>,
) -> AudioResult<()> {
    if sample_rate == 0 || channels == 0 {
        return Err(AudioError::InvalidFormat(
            "sample rate and channels must be non-zero".to_owned(),
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let temp_name = format!(".{}.{}.wav.tmp", uuid::Uuid::new_v4().simple(), sample_rate);
    let temp_path = parent.join(temp_name);

    let write_res = (|| -> AudioResult<()> {
        write_wav_pcm16(&temp_path, samples, sample_rate, channels)?;
        let default_orig = WavOrigination::now();
        let orig = origination.unwrap_or(&default_orig);
        let mut file = OpenOptions::new().read(true).write(true).open(&temp_path)?;
        if let Err(err) = append_origination_to_file(&mut file, orig) {
            tracing::warn!("Failed to stamp WAV origination metadata: {err}");
        }
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(AudioError::Io(err));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// OpenWhisper RIFF/WAVE origination metadata (matches services/audio/wav_metadata.py)
// ---------------------------------------------------------------------------

/// Append OpenWhisper `LIST INFO` (`ICRD`, `ISFT`) and Broadcast Wave `bext` chunks
/// in place to an existing RIFF/WAVE file on disk.
///
/// On failure, the file is rolled back to its original length and RIFF header size.
pub fn append_origination(path: &Path, origination: &WavOrigination) -> AudioResult<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    append_origination_to_file_with_limit(&mut file, origination, MAX_RIFF_SIZE)
}

/// Append origination chunks to an already-open read/write [`File`].
pub fn append_origination_to_file(
    file: &mut File,
    origination: &WavOrigination,
) -> AudioResult<()> {
    append_origination_to_file_with_limit(file, origination, MAX_RIFF_SIZE)
}

/// Same as [`append_origination_to_file`] with an explicit RIFF size ceiling (useful for tests).
pub fn append_origination_to_file_with_limit(
    file: &mut File,
    origination: &WavOrigination,
    max_riff_size: u64,
) -> AudioResult<()> {
    file.flush()?;
    let end = file.seek(SeekFrom::End(0))?;
    if end < 12 {
        return Err(AudioError::WavMetadata(
            "Not a RIFF WAVE file (file shorter than 12 bytes)".to_owned(),
        ));
    }

    // Verify RIFF/WAVE header before mutating.
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)?;
    if !is_wave_header(&header) {
        return Err(AudioError::WavMetadata("Not a RIFF WAVE file".to_owned()));
    }
    file.seek(SeekFrom::End(0))?;

    let mut metadata = Vec::with_capacity(700);
    if (end & 1) == 1 {
        // Pad odd-length trailing chunk (e.g. 8-bit PCM) before adding another RIFF chunk.
        metadata.push(0_u8);
    }
    metadata.extend_from_slice(&list_info_chunk(origination));
    metadata.extend_from_slice(&bext_chunk(origination));

    let new_end = end.checked_add(metadata.len() as u64).ok_or_else(|| {
        AudioError::WavMetadata("Recording is too large for RIFF metadata".into())
    })?;
    if new_end - 8 > max_riff_size {
        return Err(AudioError::WavMetadata(
            "Recording is too large for RIFF metadata".to_owned(),
        ));
    }

    let write_result = (|| -> AudioResult<()> {
        file.write_all(&metadata)?;
        write_riff_size(file, new_end)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        // Roll back to the exact untagged WAV state.
        let _ = file.set_len(end);
        let _ = write_riff_size(file, end);
        return Err(err);
    }

    Ok(())
}

/// Return `true` iff `path` is a RIFF/WAVE file with 16-bit integer PCM and 1 channel.
///
/// Mirrors `wav_metadata.is_mono_pcm16`: inspects only chunk headers before `data`
/// (up to 16 chunks), returning `false` on directories, unreadable files, or non-WAVs.
#[must_use]
pub fn is_mono_pcm16(path: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut head = [0_u8; 12];
    if file.read_exact(&mut head).is_err() || !is_wave_header(&head) {
        return false;
    }
    for _ in 0..FORMAT_SEARCH_CHUNKS {
        let mut chunk_hdr = [0_u8; 8];
        if file.read_exact(&mut chunk_hdr).is_err() {
            return false;
        }
        let id = &chunk_hdr[0..4];
        let size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        if id == b"fmt " {
            if size < 16 {
                return false;
            }
            let mut fields = [0_u8; 16];
            if file.read_exact(&mut fields).is_err() {
                return false;
            }
            let tag = u16::from_le_bytes([fields[0], fields[1]]);
            let channels = u16::from_le_bytes([fields[2], fields[3]]);
            let bits = u16::from_le_bytes([fields[14], fields[15]]);
            return tag == WAVE_FORMAT_PCM && channels == 1 && bits == 16;
        }
        if id == b"data" {
            return false;
        }
        let skip = i64::from(size) + i64::from(size & 1);
        if file.seek(SeekFrom::Current(skip)).is_err() {
            return false;
        }
    }
    false
}

/// Read the `LIST INFO` `ICRD` (creation date) tag from a WAV file, if present.
pub fn read_info_icrd(path: &Path) -> AudioResult<Option<String>> {
    read_info_field(path, b"ICRD")
}

/// Read the `LIST INFO` `ISFT` (software) tag from a WAV file, if present.
pub fn read_info_isft(path: &Path) -> AudioResult<Option<String>> {
    read_info_field(path, b"ISFT")
}

/// Read `(YYYY-MM-DD, HH:MM:SS)` from the Broadcast Wave `bext` chunk, if present.
pub fn read_bext_origination(path: &Path) -> AudioResult<Option<(String, String)>> {
    let data = fs::read(path)?;
    if !is_wave_header(&data) {
        return Ok(None);
    }
    for (id, payload) in iter_riff_chunks(&data) {
        if id != b"bext" || payload.len() < BEXT_TIME_END {
            continue;
        }
        let date = parse_ascii(&payload[BEXT_DATE_OFFSET..BEXT_TIME_OFFSET])?;
        let time = parse_ascii(&payload[BEXT_TIME_OFFSET..BEXT_TIME_END])?;
        return Ok(Some((date, time)));
    }
    Ok(None)
}

/// Read the `bext` originator string (bytes `256..288`, NUL-trimmed), if present.
pub fn read_bext_originator(path: &Path) -> AudioResult<Option<String>> {
    let data = fs::read(path)?;
    if !is_wave_header(&data) {
        return Ok(None);
    }
    for (id, payload) in iter_riff_chunks(&data) {
        if id != b"bext" || payload.len() < BEXT_ORIGINATOR_OFFSET + BEXT_ORIGINATOR_LEN {
            continue;
        }
        let raw = &payload[BEXT_ORIGINATOR_OFFSET..BEXT_ORIGINATOR_OFFSET + BEXT_ORIGINATOR_LEN];
        let trimmed = raw.split(|&b| b == 0).next().unwrap_or(&[]);
        return Ok(Some(parse_ascii(trimmed)?));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// JSON sidecar metadata helpers
// ---------------------------------------------------------------------------

/// Compute the sidecar metadata path for a WAV file (`<name>.wav.owmeta.json`).
#[must_use]
pub fn sidecar_path(wav_path: &Path) -> PathBuf {
    let mut os = wav_path.as_os_str().to_os_string();
    os.push(".owmeta.json");
    PathBuf::from(os)
}

/// Write sidecar JSON metadata atomically alongside `wav_path`.
pub fn write_sidecar(wav_path: &Path, metadata: &WavSidecarMetadata) -> AudioResult<PathBuf> {
    let dest = sidecar_path(wav_path);
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".{}.owmeta.tmp", uuid::Uuid::new_v4().simple()));
    let bytes = serde_json::to_vec_pretty(metadata)?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(AudioError::Io(err));
    }
    Ok(dest)
}

/// Read sidecar JSON metadata for `wav_path`, returning `Ok(None)` if absent.
pub fn read_sidecar(wav_path: &Path) -> AudioResult<Option<WavSidecarMetadata>> {
    let path = sidecar_path(wav_path);
    if !path.exists() {
        return Ok(None);
    }
    let data = fs::read(&path)?;
    let parsed: WavSidecarMetadata = serde_json::from_slice(&data)?;
    Ok(Some(parsed))
}

// ---------------------------------------------------------------------------
// Internal RIFF helpers
// ---------------------------------------------------------------------------

fn is_wave_header(data: &[u8]) -> bool {
    data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE"
}

fn riff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(8 + payload.len() + (payload.len() & 1));
    chunk.extend_from_slice(id);
    chunk.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    chunk.extend_from_slice(payload);
    if (payload.len() & 1) == 1 {
        chunk.push(0);
    }
    chunk
}

fn zstring(value: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(value.len() + 1);
    for b in value.bytes() {
        if b <= 0x7F {
            bytes.push(b);
        }
    }
    bytes.push(0);
    bytes
}

fn list_info_chunk(origination: &WavOrigination) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"INFO");
    payload.extend_from_slice(&riff_chunk(b"ICRD", &zstring(&origination.date)));
    payload.extend_from_slice(&riff_chunk(b"ISFT", &zstring(&origination.software)));
    riff_chunk(b"LIST", &payload)
}

fn bext_chunk(origination: &WavOrigination) -> Vec<u8> {
    let mut payload = vec![0_u8; BEXT_SIZE];
    let orig_bytes: Vec<u8> = origination
        .originator
        .bytes()
        .filter(|&b| b <= 0x7F)
        .take(BEXT_ORIGINATOR_LEN)
        .collect();
    payload[BEXT_ORIGINATOR_OFFSET..BEXT_ORIGINATOR_OFFSET + orig_bytes.len()]
        .copy_from_slice(&orig_bytes);

    let date_bytes = origination.date.as_bytes();
    let date_len = date_bytes.len().min(10);
    payload[BEXT_DATE_OFFSET..BEXT_DATE_OFFSET + date_len].copy_from_slice(&date_bytes[..date_len]);

    let time_bytes = origination.time.as_bytes();
    let time_len = time_bytes.len().min(8);
    payload[BEXT_TIME_OFFSET..BEXT_TIME_OFFSET + time_len].copy_from_slice(&time_bytes[..time_len]);

    riff_chunk(b"bext", &payload)
}

fn write_riff_size(file: &mut File, file_size: u64) -> AudioResult<()> {
    file.seek(SeekFrom::Start(4))?;
    let riff_size = (file_size - 8) as u32;
    file.write_all(&riff_size.to_le_bytes())?;
    file.seek(SeekFrom::End(0))?;
    Ok(())
}

fn iter_riff_chunks(data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut chunks = Vec::new();
    let mut offset = 12_usize;
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let Some(end) = start.checked_add(size) else {
            break;
        };
        if end > data.len() {
            break;
        }
        chunks.push((id, &data[start..end]));
        offset = end + (size & 1);
    }
    chunks
}

fn parse_ascii(bytes: &[u8]) -> AudioResult<String> {
    if bytes.iter().any(|&b| b > 0x7F) {
        return Err(AudioError::WavMetadata(
            "The WAV tag is not ASCII text".to_owned(),
        ));
    }
    // Safe because every byte is <= 0x7F.
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn read_info_field(path: &Path, tag: &[u8; 4]) -> AudioResult<Option<String>> {
    let data = fs::read(path)?;
    if !is_wave_header(&data) {
        return Ok(None);
    }
    for (id, payload) in iter_riff_chunks(&data) {
        if id != b"LIST" || payload.len() < 4 || &payload[0..4] != b"INFO" {
            continue;
        }
        return read_info_item(&payload[4..], tag);
    }
    Ok(None)
}

fn read_info_item(items: &[u8], tag: &[u8; 4]) -> AudioResult<Option<String>> {
    let mut offset = 0_usize;
    while offset + 8 <= items.len() {
        let id = &items[offset..offset + 4];
        let size = u32::from_le_bytes([
            items[offset + 4],
            items[offset + 5],
            items[offset + 6],
            items[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let Some(end) = start.checked_add(size) else {
            break;
        };
        if end > items.len() {
            break;
        }
        if id == tag {
            let value = items[start..end].split(|&b| b == 0).next().unwrap_or(&[]);
            return Ok(Some(parse_ascii(value)?));
        }
        offset = end + (size & 1);
    }
    Ok(None)
}

/// Helper to convert `f32` samples directly into `i16` when building test WAVs.
pub fn write_wav_f32_resampled_16k(
    path: &Path,
    samples: &[f32],
    src_rate: u32,
    channels: u16,
) -> AudioResult<()> {
    let mono = downmix_to_mono_f32(samples, channels);
    let resampled = resample_to_16k_f32(&mono, src_rate)?;
    let pcm = pcm_f32_to_i16(&resampled);
    write_wav_16k_mono_i16(path, &pcm)
}

/// Convert `i16` WAV samples into normalized `f32`.
#[must_use]
pub fn wav_samples_to_f32(audio: &WavAudio) -> Vec<f32> {
    audio.samples.iter().copied().map(i16_to_f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn wav_round_trip_and_origination_tags_preserve_pcm() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("sample.wav");

        let samples: Vec<i16> = (0..1_600)
            .map(|i| {
                let s = (2.0 * PI * 440.0 * (i as f64) / 16_000.0).sin() * 0.5;
                f32_to_i16(s as f32)
            })
            .collect();

        write_wav_16k_mono_i16(&wav_path, &samples).expect("write wav");
        assert!(is_mono_pcm16(&wav_path));

        let orig = WavOrigination::with_date_time("2026-12-14", "07:45:12");
        append_origination(&wav_path, &orig).expect("append origination");

        assert_eq!(
            read_info_icrd(&wav_path).expect("icrd"),
            Some("2026-12-14".to_owned())
        );
        assert_eq!(
            read_info_isft(&wav_path).expect("isft"),
            Some(SOFTWARE.to_owned())
        );
        assert_eq!(
            read_bext_origination(&wav_path).expect("bext"),
            Some(("2026-12-14".to_owned(), "07:45:12".to_owned()))
        );
        assert_eq!(
            read_bext_originator(&wav_path).expect("originator"),
            Some(ORIGINATOR.to_owned())
        );

        // PCM samples must remain bit-identical after stamping.
        let reread = read_wav_i16(&wav_path).expect("reread");
        assert_eq!(reread.sample_rate, 16_000);
        assert_eq!(reread.channels, 1);
        assert_eq!(reread.samples, samples);

        let info = probe_wav_header(&wav_path).expect("probe");
        assert!(info.is_mono_pcm16);
        assert_eq!(info.num_frames, 1_600);
        assert!((info.duration_secs - 0.1).abs() < 1e-6);
    }

    #[test]
    fn origination_handles_odd_length_file_and_riff_size_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("odd.wav");

        // Write a valid minimal 8-bit mono WAV with odd data length (3 bytes).
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut w = hound::WavWriter::create(&wav_path, spec).expect("create");
            w.write_sample(10_i8).unwrap();
            w.write_sample(20_i8).unwrap();
            w.write_sample(30_i8).unwrap();
            w.finalize().unwrap();
        }
        assert!(!is_mono_pcm16(&wav_path));

        // Simulate unpadded odd length by trimming final pad byte if hound wrote one.
        let mut raw = fs::read(&wav_path).unwrap();
        if raw.len().is_multiple_of(2) {
            raw.pop();
            let riff_sz = (raw.len() - 8) as u32;
            raw[4..8].copy_from_slice(&riff_sz.to_le_bytes());
            fs::write(&wav_path, &raw).unwrap();
        }
        assert_eq!(fs::metadata(&wav_path).unwrap().len() % 2, 1);

        let orig = WavOrigination::with_date_time("2026-01-02", "03:04:05");
        // Refuses when RIFF size limit is exceeded, leaving file untouched.
        {
            let before = fs::read(&wav_path).unwrap();
            let mut f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&wav_path)
                .unwrap();
            let err = append_origination_to_file_with_limit(&mut f, &orig, 100).unwrap_err();
            assert!(err.to_string().contains("too large"));
            drop(f);
            assert_eq!(fs::read(&wav_path).unwrap(), before);
        }

        // Normal append succeeds and pads odd length cleanly.
        append_origination(&wav_path, &orig).expect("append odd");
        assert_eq!(
            read_bext_origination(&wav_path).unwrap(),
            Some(("2026-01-02".to_owned(), "03:04:05".to_owned()))
        );
    }

    #[test]
    fn is_mono_pcm16_rejects_stereo_dirs_and_non_wavs() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!is_mono_pcm16(dir.path()));

        let text_path = dir.path().join("notes.txt");
        fs::write(&text_path, b"not a wav file at all").unwrap();
        assert!(!is_mono_pcm16(&text_path));

        let stereo_path = dir.path().join("stereo.wav");
        write_wav_pcm16(&stereo_path, &[0, 0, 100, -100], 48_000, 2).unwrap();
        assert!(!is_mono_pcm16(&stereo_path));

        // Reading stereo 48kHz as 16kHz mono resamples & downmixes cleanly.
        let mono_16k = read_wav_as_16k_mono_i16(&stereo_path).unwrap();
        assert!(!mono_16k.is_empty());
    }

    #[test]
    fn sidecar_metadata_round_trip_and_atomic_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("dictation.wav");
        let samples = vec![1000_i16; 800];
        let orig = WavOrigination::with_date_time("2026-12-14", "10:11:12");

        write_wav_atomic_with_origination(&wav_path, &samples, 16_000, 1, Some(&orig))
            .expect("atomic write");
        assert_eq!(
            read_info_icrd(&wav_path).unwrap(),
            Some("2026-12-14".to_owned())
        );

        let mut tags = BTreeMap::new();
        tags.insert("profile".to_owned(), "notes".to_owned());
        let sidecar = WavSidecarMetadata {
            originator: ORIGINATOR.to_owned(),
            software: SOFTWARE.to_owned(),
            created_at: "2026-12-14T10:11:12".to_owned(),
            sample_rate: 16_000,
            channels: 1,
            duration_secs: 0.05,
            device_name: Some("USB Mic".to_owned()),
            tags,
        };
        let sidecar_file = write_sidecar(&wav_path, &sidecar).expect("write sidecar");
        assert!(sidecar_file.exists());
        assert_eq!(read_sidecar(&wav_path).unwrap(), Some(sidecar));
    }
}
