//! Seekable 16 kHz meeting playback (A25-39, A25-51).
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use ow_core::meeting_audio::{MeetingAudio, MeetingChunk};
use ow_db::{Meeting, MeetingsRepository};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use crate::capture::SpoolManifest;

const RATE: u32 = 16_000;
const BLOCK: usize = 10 * RATE as usize;
const UNAVAILABLE: &str = "Meeting audio is unavailable.";

pub(crate) fn plain(path: &Path, dir: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir { meta.is_dir() } else { meta.is_file() }
}

const SYSTEM_TRACKS: [&str; 3] = [
    "session_loopback.wav",
    "loopback_session.wav",
    "loopback.wav",
];

/// Both Rust and Python session names are accepted. Mixed playback and mic audio
/// are deliberately excluded, including links to them.
pub fn system_audio_track(root: &Path) -> Option<PathBuf> {
    if !plain(root, true) {
        return None;
    }
    SYSTEM_TRACKS
        .iter()
        .map(|name| root.join(name))
        .find(|p| plain(p, false))
}

pub(crate) fn is_system_track(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| SYSTEM_TRACKS.contains(&n))
        && path.parent().is_some_and(|dir| plain(dir, true))
        && plain(path, false)
}

/// A meeting can retain its screenshots and manifest after audio has gone.
pub fn local_recording_folder(meeting: &Meeting) -> Option<&Path> {
    let root = Path::new(meeting.spool_dir.as_deref()?);
    (root.is_absolute() && plain(root, true)).then_some(root)
}

pub fn local_audio(repo: &MeetingsRepository, meeting: &Meeting) -> Option<MeetingAudio> {
    let root = local_recording_folder(meeting)?;
    let find = |names: &[&str]| names.iter().map(|n| root.join(n)).find(|p| plain(p, false));
    if let Some(path) = find(&["meeting-mix.wav", "mix.wav", "mix_session.wav"]) {
        return Some(MeetingAudio::Track(path));
    }
    let mic = find(&["mic.wav", "session_mic.wav", "mic_session.wav"]);
    let system = system_audio_track(root);
    if mic.is_some() != system.is_some() {
        return mic.or(system).map(MeetingAudio::Track);
    }
    if let Some(recording) = native_chunks(root, &meeting.id) {
        return Some(recording);
    }
    let parts = repo.legacy_audio_chunks(&meeting.id, root).ok()?;
    if !parts.is_empty() && parts.iter().all(|c| plain(&root.join(&c.name), false)) {
        return Some(MeetingAudio::Chunks {
            dir: root.to_path_buf(),
            cache_dir: Some(root.to_path_buf()),
            parts,
        });
    }
    mic.or(system).map(MeetingAudio::Track)
}

fn native_chunks(root: &Path, id: &str) -> Option<MeetingAudio> {
    let dir = root.join("chunks");
    let file = root.join("manifest.json");
    if !plain(&dir, true) || !plain(&file, false) {
        return None;
    }
    let doc: SpoolManifest =
        serde_json::from_reader(std::io::BufReader::new(fs::File::open(file).ok()?)).ok()?;
    if doc.meeting_id != id || doc.chunks.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(doc.chunks.len());
    for (seq, c) in doc.chunks.into_iter().enumerate() {
        let part = MeetingChunk {
            id: seq as i64,
            name: c.path.strip_prefix("chunks/")?.to_owned(),
            start_s: c.start_s,
            duration_s: c.end_s - c.start_s,
        };
        if !part.valid() || !plain(&dir.join(&part.name), false) {
            return None;
        }
        parts.push(part);
    }
    Some(MeetingAudio::Chunks {
        dir,
        cache_dir: Some(root.to_owned()),
        parts,
    })
}

fn samples(s: f64) -> usize {
    (s * f64::from(RATE)).round_ties_even() as usize
}

fn validate(dir: &Path, parts: &[MeetingChunk]) -> Result<(), String> {
    if parts.is_empty()
        || !plain(dir, true)
        || parts
            .iter()
            .any(|c| !c.valid() || !plain(&dir.join(&c.name), false))
    {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

/// The output is a private temporary file supplied by the caller. Never add
/// generated files to the list of materials shared with a paired computer.
pub fn render_mono(dir: &Path, parts: &[MeetingChunk], output: &Path) -> Result<(), String> {
    validate(dir, parts)?;
    let spec = WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut spans = Vec::with_capacity(parts.len());
    let mut frames = 0;
    for chunk in parts {
        let start = samples(chunk.start_s);
        spans.push((start, start + samples(chunk.duration_s), chunk));
        frames = frames.max(samples(chunk.start_s + chunk.duration_s));
    }
    if frames == 0 {
        return Err(UNAVAILABLE.into());
    }
    spans.sort_by_key(|s| s.0);
    let mut writer = WavWriter::create(output, spec).map_err(|e| e.to_string())?;
    let mut sums = vec![0i64; BLOCK];
    let mut counts = vec![0u32; BLOCK];
    let mut next = 0;
    let mut active = Vec::new();
    for base in (0..frames).step_by(BLOCK) {
        let stop = frames.min(base + BLOCK);
        let len = stop - base;
        sums[..len].fill(0);
        counts[..len].fill(0);
        while next < spans.len() && spans[next].0 < stop {
            active.push(spans[next]);
            next += 1;
        }
        active.retain(|&(_, end, _)| end > base);
        for &(start, end, chunk) in &active {
            let from = start.max(base);
            let to = end.min(stop);
            if to <= from {
                continue;
            }
            let mut wav = WavReader::open(dir.join(&chunk.name)).map_err(|e| e.to_string())?;
            if wav.spec() != spec || from - start >= wav.duration() as usize {
                continue;
            }
            if from > start {
                wav.seek((from - start) as u32).map_err(|e| e.to_string())?
            }
            for (index, sample) in wav.samples::<i16>().take(to - from).enumerate() {
                let slot = from - base + index;
                sums[slot] += i64::from(sample.map_err(|e| e.to_string())?);
                counts[slot] += 1;
            }
        }
        let mut block = writer.get_i16_writer(len as u32);
        for i in 0..len {
            // Python's // rounds negative means down, not towards zero.
            block.write_sample(sums[i].div_euclid(i64::from(counts[i].max(1))) as i16);
        }
        block.flush().map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

fn meeting_lock(dir: &Path) -> Arc<Mutex<()>> {
    type Locks = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = locks.get(dir).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(dir.into(), Arc::downgrade(&lock));
    lock
}

/// Only local spools own a persistent playback cache. Atomic publication
/// prevents the dashboard from serving a partially written mix.
pub fn local_playback(recording: MeetingAudio) -> Result<PathBuf, String> {
    let (dir, cache, parts) = match recording {
        MeetingAudio::Track(path) => return Ok(path),
        MeetingAudio::Chunks {
            dir,
            cache_dir: Some(root),
            parts,
        } if plain(&root, true) => (dir, root, parts),
        MeetingAudio::Chunks { .. } => return Err(UNAVAILABLE.into()),
    };
    let lock = meeting_lock(&cache);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    validate(&dir, &parts)?;
    let mut watermark = Vec::with_capacity(parts.len());
    let mut timeline = Vec::with_capacity(parts.len());
    for part in &parts {
        let meta = dir.join(&part.name).metadata().map_err(|e| e.to_string())?;
        let stamp = meta
            .modified()
            .map_err(|e| e.to_string())?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        watermark.push((part.id, meta.len(), stamp.as_nanos() as u64));
        timeline.push((&part.name, part.start_s, part.duration_s));
    }
    let expected = json!({"watermark":watermark,"timeline":timeline});
    let output = cache.join("playback.wav");
    let metadata = cache.join("playback.json");
    if plain(&output, false)
        && plain(&metadata, false)
        && let Ok(bytes) = fs::read(&metadata)
        && let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
        && doc == expected
    {
        return Ok(output);
    }
    let tmp = NamedTempFile::new_in(&cache).map_err(|e| e.to_string())?;
    let mut info = NamedTempFile::new_in(&cache).map_err(|e| e.to_string())?;
    render_mono(&dir, &parts, tmp.path())?;
    serde_json::to_writer(&mut info, &expected).map_err(|e| e.to_string())?;
    info.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(&output).map_err(|e| e.to_string())?;
    info.persist(&metadata).map_err(|e| e.to_string())?;
    Ok(output)
}

/// A hosted bundle must stay immutable. Hold its temporary mix through the
/// player's open call; the player keeps the file handle until unload.
pub enum PreparedAudio {
    Saved(PathBuf),
    Temporary(tempfile::TempPath),
}

impl AsRef<Path> for PreparedAudio {
    fn as_ref(&self) -> &Path {
        match self {
            Self::Saved(path) => path,
            Self::Temporary(file) => file,
        }
    }
}

pub fn prepare(recording: MeetingAudio) -> Result<PreparedAudio, String> {
    if let MeetingAudio::Chunks {
        dir,
        cache_dir: None,
        parts,
    } = &recording
    {
        let output = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile()
            .map_err(|e| e.to_string())?
            .into_temp_path();
        render_mono(dir, parts, &output)?;
        return Ok(PreparedAudio::Temporary(output));
    }
    local_playback(recording).map(PreparedAudio::Saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(dir: &Path, name: &str, data: &[i16], rate: u32) {
        let spec = WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut out = WavWriter::create(dir.join(name), spec).unwrap();
        for &v in data {
            out.write_sample(v).unwrap()
        }
        out.finalize().unwrap();
    }

    fn part(id: i64, file: &str, start: usize, len: usize) -> MeetingChunk {
        MeetingChunk {
            id,
            name: file.into(),
            start_s: start as f64 / RATE as f64,
            duration_s: len as f64 / RATE as f64,
        }
    }

    fn read(path: &Path) -> Vec<i16> {
        WavReader::open(path)
            .unwrap()
            .samples()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn block_mixes_round_down_and_seek_into_overlapping_chunks() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        wav(dir, "mic.wav", &[-1, -43, -81, -101], RATE);
        wav(dir, "loop.wav", &[20, 18], RATE);
        wav(dir, "wrong-rate.wav", &[500; 5], 8000);
        let chunks = [
            part(2, "loop.wav", BLOCK - 1, 2),
            part(1, "mic.wav", BLOCK - 2, 4),
            part(3, "wrong-rate.wav", BLOCK, 5),
        ];
        let file = dir.join("out.wav");
        render_mono(dir, &chunks, &file).unwrap();
        let pcm = read(&file);
        assert_eq!(pcm.len(), BLOCK + 5);
        assert!(pcm[..BLOCK - 2].iter().all(|s| *s == 0));
        assert_eq!(&pcm[BLOCK - 2..], [-1, -12, -32, -101, 0, 0, 0]);
    }

    #[test]
    fn native_and_imported_chunks_are_resolved_by_meeting_and_mix_outside_the_chunk_folder() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let db = ow_db::Database::in_memory().unwrap();
        let repo = MeetingsRepository::new(db.clone());
        let meeting = repo
            .create(ow_db::NewMeeting {
                id: Some("day".into()),
                title: "Daily".into(),
                spool_dir: Some(root.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .unwrap();
        let chunks = root.join("chunks");
        fs::create_dir(&chunks).unwrap();
        wav(&chunks, "a.wav", &[15, 20], RATE);
        let manifest = json!({"meeting_id":"day","title":"Daily","status":"finalized","sample_rate":16000,
            "started_at":"now","updated_at":"now","chunks":[{"id":"ch_0","channel":"mic","committed":true,
            "path":"chunks/a.wav","start_s":0.0,"end_s":0.000125,"sample_count":2}]});
        fs::write(root.join("manifest.json"), manifest.to_string()).unwrap();
        let output = local_playback(local_audio(&repo, &meeting).unwrap()).unwrap();
        assert_eq!(read(&output), [15, 20]);
        assert_eq!(output, root.join("playback.wav"));
        assert_eq!(crate::recovery::reconcile_orphan_wavs(root).len(), 1);
        fs::remove_file(root.join("manifest.json")).unwrap();
        wav(root, "new.wav", &[-1, -2], RATE);
        db.with_conn(|conn|{
            conn.execute_batch("CREATE TABLE meeting_audio_chunks(id INTEGER,meeting_id TEXT,file_path TEXT,start_s REAL,duration_s REAL)")?;
            conn.execute("INSERT INTO meeting_audio_chunks VALUES (1,'day',?1,0.0,0.000125)",[root.join("new.wav").to_string_lossy()])?;
            Ok(())
        }).unwrap();
        assert_eq!(
            read(&local_playback(local_audio(&repo, &meeting).unwrap()).unwrap()),
            [-1, -2]
        );
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE meeting_audio_chunks SET file_path=?1",
                [chunks.join("a.wav").to_string_lossy()],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(local_audio(&repo, &meeting).is_none());
    }

    #[test]
    fn playback_cache_tracks_size_timing_and_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        wav(dir, "clip.wav", &[10, 15], RATE);
        let plan = |start| MeetingAudio::Chunks {
            cache_dir: Some(dir.to_owned()),
            dir: dir.to_owned(),
            parts: vec![part(1, "clip.wav", start, 2)],
        };
        let private = prepare(MeetingAudio::Chunks {
            dir: dir.to_owned(),
            cache_dir: None,
            parts: vec![part(1, "clip.wav", 0, 2)],
        })
        .unwrap();
        assert_eq!(read(private.as_ref()), [10, 15]);
        assert!(!dir.join("playback.wav").exists());
        let output = local_playback(plan(0)).unwrap();
        assert_eq!(read(&output), [10, 15]);
        let meta = output.metadata().unwrap().modified().unwrap();
        assert_eq!(local_playback(plan(0)).unwrap(), output);
        assert_eq!(meta, output.metadata().unwrap().modified().unwrap());
        assert_eq!(read(&local_playback(plan(1)).unwrap()), [0, 10, 15]);
        wav(dir, "clip.wav", &[5], RATE);
        assert_eq!(read(&local_playback(plan(1)).unwrap()), [0, 5, 0]);
        assert_eq!(read(private.as_ref()), [10, 15]);
        assert!(render_mono(dir, &[part(1, "../clip.wav", 0, 2)], &output).is_err());
        assert!(render_mono(dir, &[part(1, "playback.wav", 0, 2)], &output).is_err());
        assert!(render_mono(dir, &[part(1, "missing.wav", 0, 2)], &output).is_err());
        assert_eq!(read(&output), [0, 5, 0]);
    }
}
