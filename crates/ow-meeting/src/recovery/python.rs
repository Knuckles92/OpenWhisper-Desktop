//! Reconcile the private, migrated copy of Python's capture spool. Keep
//! registered text and chunk identities, and decode only unattended audio.
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ow_core::meeting_audio::MeetingChunk;
use ow_db::MeetingsRepository;
use ow_db::meetings::PythonChunk;
use ow_engine::{CancellationToken, TARGET_SAMPLE_RATE as RATE};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::InterruptedMeeting;
use crate::asr::{MeetingAsrWorker, offline_segment_id, stable_segment_id};
use crate::capture::{AudioChannel, AudioFrame, SessionWav, pcm16_le_to_f32, write_pcm_stream};
use crate::error::{MeetingError, MeetingResult};
use crate::playback::{plain, render_mono};
use crate::state::{MeetingStateStore, StoredSegment};

const CHANNELS: [AudioChannel; 2] = [AudioChannel::Me, AudioChannel::Others];
const MAX_SAMPLES: u64 = (u32::MAX as u64 - 128) / 2;

#[derive(Deserialize)]
struct Session {
    #[serde(default)]
    origin_s: f64,
    sample_rate: u32,
    pcm_origin_s: Option<f64>,
    pcm_active: Option<bool>,
}

#[derive(Deserialize)]
struct Sidecar {
    meeting_id: String,
    channel: String,
    seq: u32,
    start_s: f64,
}

fn metadata<T: DeserializeOwned>(path: &Path) -> Option<T> {
    if !plain(path, false) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(65537)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 65536 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn valid_time(s: f64) -> bool {
    s.is_finite() && s >= 0.0 && s * f64::from(RATE) <= MAX_SAMPLES as f64
}

fn chunk_name(name: &str, channel: &str, seq: u32) -> bool {
    name == format!("{channel}_{seq:05}.wav") || name == format!("{channel}_{seq:05}.recovered.wav")
}

fn stranded(dir: &Path, id: &str) -> MeetingResult<Vec<PythonChunk>> {
    let mut chunks = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".recovery.json"))
        else {
            continue;
        };
        let Some(meta) = metadata::<Sidecar>(&path) else {
            continue;
        };
        if meta.meeting_id != id
            || !matches!(meta.channel.as_str(), "mic" | "loopback")
            || !chunk_name(name, &meta.channel, meta.seq)
            || !valid_time(meta.start_s)
        {
            continue;
        }
        let mut file_path = dir.join(name);
        if !plain(&file_path, false) {
            file_path = dir.join(format!("{name}.orphan"));
        }
        if !plain(&file_path, false) || !SessionWav::open(&file_path).is_ok_and(|w| w.samples > 0) {
            continue;
        }
        chunks.push(PythonChunk {
            id: 0,
            channel: meta.channel,
            seq: meta.seq,
            start_s: meta.start_s,
            file_path,
            committed: false,
        });
    }
    chunks.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    Ok(chunks)
}

fn session_paths(dir: &Path, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    (
        dir.join(format!("{name}_session.wav")),
        dir.join(format!("{name}_session.16k.pcm")),
        dir.join(format!("{name}_session.pcm")),
    )
}

pub(super) fn scan(
    folders: &ow_db::storage::MeetingFolders,
    repo: &MeetingsRepository,
) -> MeetingResult<Vec<InterruptedMeeting>> {
    let mut found = Vec::new();
    for (id, dir, interrupted) in &repo.python_spools()? {
        if !folders.allows(id, dir)
            || !plain(dir, true)
            || dir.join(".deleted").try_exists().unwrap_or(true)
            || dir.join("manifest.json").symlink_metadata().is_ok()
        {
            continue;
        }
        let orphans = stranded(dir, id)?;
        let mut ends = [0.; 2];
        let mut audio = [false; 2];
        for (i, ch) in CHANNELS.iter().enumerate() {
            let name = ch.wire_name();
            let (wav, prefix, pcm) = session_paths(dir, name);
            let finalized =
                plain(&wav, false) && SessionWav::open(&wav).is_ok_and(|w| w.samples > 0);
            if !finalized
                && let Some(meta) = metadata::<Session>(&dir.join(format!("{name}_session.json")))
            {
                let has_prefix = super::has_non_empty(&prefix);
                if has_prefix {
                    ends[i] =
                        meta.origin_s + (prefix.metadata()?.len() / 2) as f64 / f64::from(RATE);
                }
                if super::has_non_empty(&pcm)
                    && meta.sample_rate > 0
                    && meta.pcm_active.unwrap_or(true)
                    && (!has_prefix || meta.pcm_origin_s.is_some())
                {
                    let end = meta.pcm_origin_s.unwrap_or(meta.origin_s)
                        + (pcm.metadata()?.len() / 2) as f64 / f64::from(meta.sample_rate);
                    ends[i] = ends[i].max(end);
                }
            }
            audio[i] = finalized || ends[i] > 0. || orphans.iter().any(|c| c.channel == name);
        }
        if !interrupted && ends == [0.; 2] && orphans.is_empty() {
            continue;
        }
        let Some(row) = repo.get(id)? else {
            continue;
        };
        let registered = repo.python_chunks(id)?;
        let pending = registered.iter().filter(|c| !c.committed).count();
        let identities: HashSet<_> = registered.iter().map(|c| (&c.channel, c.seq)).collect();
        let mut missing = HashSet::new();
        for chunk in &orphans {
            if !identities.contains(&(&chunk.channel, chunk.seq)) {
                missing.insert((&chunk.channel, chunk.seq));
            }
        }
        if !interrupted && missing.is_empty() && pending == 0 {
            for chunk in &registered {
                if let Some(i) = CHANNELS.iter().position(|c| c.wire_name() == chunk.channel)
                    && ends[i] > 0.
                    && chunk.file_path.parent() == Some(dir)
                    && plain(&chunk.file_path, false)
                    && let Ok(wav) = SessionWav::open(&chunk.file_path)
                    && chunk.start_s
                        + wav.samples as f64 / f64::from(wav.rate)
                        + 0.5 / f64::from(RATE)
                        >= ends[i]
                {
                    ends[i] = 0.;
                }
            }
            if ends == [0.; 2] {
                continue;
            }
        }
        found.push(InterruptedMeeting {
            meeting_id: id.clone(),
            title: row.title,
            spool_dir: dir.clone(),
            started_at: row.started_at.to_rfc3339(),
            has_mic_audio: audio[0] || registered.iter().any(|c| c.channel == "mic"),
            has_loopback_audio: audio[1] || registered.iter().any(|c| c.channel == "loopback"),
            uncommitted_chunks: pending + missing.len(),
            remote_asr_used: false,
            unavailable: false,
            python: true,
        });
    }
    Ok(found)
}

struct Track<'a> {
    id: &'a str,
    channel: AudioChannel,
    origin: f64,
    cursor: u64,
    pcm: File,
    worker: Option<&'a MeetingAsrWorker>,
    cancel: &'a CancellationToken,
    decoded: &'a mut Vec<StoredSegment>,
}

impl Track<'_> {
    /// A committed chunk, a sidecar, and the session PCM can all cover
    /// the same interval. Only the suffix beyond the current cursor is new.
    fn append(
        &mut self,
        source: Source,
        start: f64,
        committed: bool,
        chunk_id: i64,
    ) -> MeetingResult<()> {
        let mut source = source;
        let (rate, samples) = source.spec()?;
        if !valid_time(start)
            || !(8000..=384000).contains(&rate)
            || !valid_time(start + samples as f64 / f64::from(rate))
        {
            return Err(MeetingError::Capture(
                "Invalid imported meeting audio timing.".into(),
            ));
        }
        let covered = self.origin + self.cursor as f64 / f64::from(RATE);
        let skip = ((covered - start).max(0.0) * f64::from(rate)).round() as u64;
        // Work in bounded windows, even when the old profile has only one
        // long native-rate session file. Ignore a torn last half-sample.
        for from in (skip..samples).step_by(20 * rate as usize) {
            self.cancel.check()?;
            let count = (samples - from).min(20 * u64::from(rate)) as usize;
            let bytes = source.read(from, count)?;
            let pcm = convert(bytes, rate)?;
            let start_s = start + from as f64 / f64::from(rate);
            let offset = ((start_s - self.origin) * f64::from(RATE)).round_ties_even() as u64;
            if offset > self.cursor + 1 {
                self.pcm.seek(SeekFrom::Start(2 * offset))?;
                self.cursor = offset;
            }
            self.pcm.write_all(&pcm)?;
            self.cursor += (pcm.len() / 2) as u64;
            let Some(worker) = self.worker.filter(|_| !committed) else {
                continue;
            };
            let frame = AudioFrame {
                channel: self.channel,
                start_s,
                end_s: start_s + (pcm.len() / 2) as f64 / f64::from(RATE),
                samples_16k: pcm16_le_to_f32(&pcm),
            };
            let lines = worker.decode_frame(&frame, self.cancel, |time, i| {
                if chunk_id > 0 && from == skip {
                    stable_segment_id(self.id, chunk_id, i)
                } else {
                    offline_segment_id(self.id, self.channel.wire_name(), time, i)
                }
            })?;
            self.decoded.extend(lines);
        }
        Ok(())
    }
}

enum Source {
    Wav(SessionWav),
    Pcm(File, u32),
}

impl Source {
    fn spec(&self) -> MeetingResult<(u32, u64)> {
        Ok(match self {
            Self::Wav(w) => (w.rate, w.samples as u64),
            Self::Pcm(f, rate) => (*rate, f.metadata()?.len() / 2),
        })
    }
    fn read(&mut self, from: u64, count: usize) -> MeetingResult<Vec<u8>> {
        match self {
            Self::Wav(w) => w.read(from as usize..from as usize + count),
            Self::Pcm(file, _) => {
                file.seek(SeekFrom::Start(from * 2))?;
                let mut bytes = vec![0; count * 2];
                file.read_exact(&mut bytes)?;
                Ok(bytes)
            }
        }
    }
}

fn convert(bytes: Vec<u8>, rate: u32) -> MeetingResult<Vec<u8>> {
    if rate == RATE {
        return Ok(bytes);
    }
    let size = (((bytes.len() / 2) as f64 * f64::from(RATE) / f64::from(rate)).round_ties_even()
        as usize)
        .max(1);
    if bytes.iter().all(|&b| b == 0) {
        return Ok(vec![0; size * 2]);
    }
    let mono = pcm16_le_to_f32(&bytes);
    let converted = ow_engine::streaming::fft_resample(&mono, size)?;
    Ok(converted
        .into_iter()
        .flat_map(|v| ((v.clamp(-1., 1.) * 32767.) as i16).to_le_bytes())
        .collect())
}

pub(super) struct Converted {
    pub mic: Option<PathBuf>,
    pub system: Option<PathBuf>,
    pub segments: Vec<StoredSegment>,
}

pub(super) fn recover(
    item: &InterruptedMeeting,
    repo: &MeetingsRepository,
    store: &MeetingStateStore,
    worker: Option<&MeetingAsrWorker>,
    cancel: &CancellationToken,
) -> MeetingResult<Converted> {
    let dir = &item.spool_dir;
    let id = &item.meeting_id;
    let mut chunks = BTreeMap::new();
    for chunk in repo.python_chunks(id)? {
        let filename = chunk
            .file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if chunk.file_path.parent() != Some(dir)
            || !matches!(chunk.channel.as_str(), "mic" | "loopback")
            || !chunk_name(filename, &chunk.channel, chunk.seq)
            || !plain(&chunk.file_path, false)
        {
            return Err(MeetingError::Capture(
                "Missing or unsafe imported meeting audio chunk.".into(),
            ));
        }
        chunks.insert((chunk.channel.clone(), chunk.seq), chunk);
    }
    for chunk in stranded(dir, id)? {
        chunks
            .entry((chunk.channel.clone(), chunk.seq))
            .or_insert(chunk);
    }
    let mut decoded = Vec::new();
    let mut parts = Vec::new();
    let mut paths = [None, None];
    for (i, channel) in CHANNELS.into_iter().enumerate() {
        cancel.check()?;
        let name = channel.wire_name();
        let (wav, prefix, pcm) = session_paths(dir, name);
        let meta = metadata::<Session>(&dir.join(format!("{name}_session.json")));
        let origin = meta.as_ref().map_or(0., |m| m.origin_s);
        if !valid_time(origin) {
            return Err(MeetingError::Capture("Invalid session origin.".into()));
        }
        let mut track = Track {
            id,
            channel,
            origin,
            cursor: 0,
            pcm: tempfile::tempfile_in(dir)?,
            worker,
            cancel,
            decoded: &mut decoded,
        };
        let mut ordered: Vec<_> = chunks.values().filter(|c| c.channel == name).collect();
        ordered.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
        for chunk in ordered {
            cancel.check()?;
            let input = SessionWav::open(&chunk.file_path)?;
            track.append(Source::Wav(input), chunk.start_s, chunk.committed, chunk.id)?;
        }
        if let Some(done) = plain(&wav, false)
            .then(|| SessionWav::open(&wav).ok())
            .flatten()
            .filter(|w| w.samples > 0)
        {
            track.append(Source::Wav(done), origin, false, 0)?;
        } else if super::has_non_empty(&prefix) || super::has_non_empty(&pcm) {
            let meta = meta.ok_or_else(|| {
                MeetingError::Capture(
                    "Cannot place imported PCM without its session metadata.".into(),
                )
            })?;
            let has_prefix = super::has_non_empty(&prefix);
            if has_prefix {
                track.append(Source::Pcm(File::open(prefix)?, RATE), origin, false, 0)?;
            }
            // An inactive window is left over from a successful conversion.
            // Old metadata without an origin cannot safely place a second copy.
            if super::has_non_empty(&pcm)
                && meta.pcm_active.unwrap_or(true)
                && (!has_prefix || meta.pcm_origin_s.is_some())
            {
                track.append(
                    Source::Pcm(File::open(pcm)?, meta.sample_rate),
                    meta.pcm_origin_s.unwrap_or(origin),
                    false,
                    0,
                )?;
            }
        }
        if track.cursor == 0 {
            continue;
        }
        let filename = format!("session_{name}.wav");
        let output = dir.join(&filename);
        track.pcm.rewind()?;
        write_pcm_stream(&output, track.pcm, track.cursor * 2, RATE)?;
        paths[i] = Some(output);
        parts.push(MeetingChunk {
            id: i as i64,
            name: filename,
            start_s: origin,
            duration_s: track.cursor as f64 / f64::from(RATE),
        });
    }
    if parts.len() == 2 {
        let mix = tempfile::NamedTempFile::new_in(dir)?;
        render_mono(dir, &parts, mix.path()).map_err(MeetingError::Capture)?;
        mix.persist(dir.join("meeting-mix.wav"))
            .map_err(|e| e.error)?;
    }
    cancel.check()?;
    let existing = store.segments();
    let mut next_seq = existing.iter().map(|s| s.seq).max().unwrap_or(0);
    let mut ids: HashSet<_> = existing.into_iter().map(|s| s.id).collect();
    decoded.retain(|s| ids.insert(s.id.clone()));
    decoded.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    for line in &mut decoded {
        next_seq += 1;
        line.seq = next_seq;
    }
    let [mic, system] = paths;
    Ok(Converted {
        mic,
        system,
        segments: decoded,
    })
}
