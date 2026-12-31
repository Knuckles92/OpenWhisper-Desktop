//! Crash detection, spool scan, raw PCM tail salvage, orphan WAV reconciliation, and
//! headless local recovery finalization (`A24-36`..`A24-40`, `a25-remote-meeting-consent`).

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use ow_db::MeetingsRepository;
use ow_engine::{CancellationToken, TARGET_SAMPLE_RATE};
use serde::{Deserialize, Serialize};

use crate::asr::MeetingAsrWorker;
use crate::capture::{AudioChannel, SessionWav, SpoolManifest, session_offset, write_pcm_stream};
use crate::error::{MeetingError, MeetingResult};
use crate::playback::plain;
use crate::state::{MeetingState, MeetingStateStore, StoredSegment};

mod cleanup;
mod python;
pub use cleanup::delete_meeting_with_recordings;

/// One interrupted meeting discovered on startup inside `spool_root`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterruptedMeeting {
    pub meeting_id: String,
    pub title: String,
    pub spool_dir: PathBuf,
    pub started_at: String,
    pub has_mic_audio: bool,
    pub has_loopback_audio: bool,
    pub uncommitted_chunks: usize,
    /// A locally owned interrupted meeting whose approved drive is offline.
    /// Refresh the scan after reconnection before recovering or discarding.
    #[serde(default)]
    pub unavailable: bool,
    /// `true` when the interrupted meeting used a remote paired host. Per
    /// `a25-remote-meeting-consent`, automatic recovery NEVER retransmits stored audio
    /// to a remote host — it stays strictly on this computer.
    pub remote_asr_used: bool,
    #[serde(skip)]
    python: bool,
}

/// Outcome of headless recovery finalization for an interrupted meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub meeting_id: String,
    pub salvaged_mic_wav: Option<PathBuf>,
    pub salvaged_loopback_wav: Option<PathBuf>,
    pub recovered_segments: usize,
    pub kept_local_only: bool,
}

/// The active folder, the original profile folder and individual recordings
/// deliberately left behind may each contain interrupted meetings.
pub fn scan_profile_meetings(
    folders: &ow_db::storage::MeetingFolders,
    repo: &MeetingsRepository,
    active: Option<&str>,
) -> MeetingResult<Vec<InterruptedMeeting>> {
    let mut found = std::collections::BTreeMap::new();
    for root in folders.roots() {
        for item in scan_excluding_live(root, active)? {
            if folders.allows(&item.meeting_id, &item.spool_dir) {
                found.entry(item.meeting_id.clone()).or_insert(item);
            }
        }
    }
    for dir in folders.retained() {
        if let Some(item) = inspect_spool(dir.clone(), active)
            && folders.allows(&item.meeting_id, dir)
        {
            found.entry(item.meeting_id.clone()).or_insert(item);
        }
    }
    for item in python::scan(folders, repo)? {
        found.insert(item.meeting_id.clone(), item);
    }
    // A drive can be detached at startup or between the dialog and a retry.
    // Keep the pending row visible even though we cannot inspect the spool.
    for (id, dir) in folders.disconnected() {
        if active == Some(&id) {
            continue;
        }
        let Some(row) = repo.get(&id)? else { continue };
        if !matches!(
            row.status.as_str(),
            "active" | "paused" | "ending" | "needs_recovery"
        ) {
            continue;
        }
        if row
            .state_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .is_some_and(|s| {
                s["finalization"]["card_deferred"] == true
                    || s["runtime"]["finalization_deferred"] == true
            })
        {
            continue;
        }
        found.insert(
            id.clone(),
            InterruptedMeeting {
                meeting_id: id,
                title: row.title,
                started_at: row.started_at.to_rfc3339(),
                spool_dir: dir,
                has_mic_audio: false,
                has_loopback_audio: false,
                uncommitted_chunks: 0,
                remote_asr_used: false,
                python: false,
                unavailable: true,
            },
        );
    }
    Ok(found.into_values().collect())
}

/// Scan `spool_root` for meetings whose process crashed before finalization completed.
pub fn scan_interrupted_meetings(spool_root: &Path) -> MeetingResult<Vec<InterruptedMeeting>> {
    scan_excluding_live(spool_root, None)
}

fn scan_excluding_live(
    spool_root: &Path,
    active: Option<&str>,
) -> MeetingResult<Vec<InterruptedMeeting>> {
    if spool_root.symlink_metadata().is_ok() && !plain(spool_root, true) {
        return Err(MeetingError::Capture(
            "The meeting recordings folder is unavailable.".into(),
        ));
    }
    let entries = match std::fs::read_dir(spool_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut found = Vec::new();
    for entry in entries {
        if let Some(item) = inspect_spool(entry?.path(), active) {
            found.push(item);
        }
    }
    found.sort_by(|a, b| a.meeting_id.cmp(&b.meeting_id));
    Ok(found)
}

fn read_manifest(dir: &Path) -> Option<SpoolManifest> {
    let path = dir.join("manifest.json");
    if !plain(&path, false) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn inspect_spool(dir: PathBuf, active: Option<&str>) -> Option<InterruptedMeeting> {
    // Opening the live manifest for inspection can block its atomic replacement
    // on Windows. Exclude the recording before looking inside its folder.
    if active.is_some_and(|id| dir.file_name() == Some(id.as_ref())) {
        return None;
    }
    if !plain(&dir, true) || dir.join(".deleted").exists() {
        return None;
    }
    let meeting_id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    if !ow_core::host_records::valid_record_id(&meeting_id) {
        return None;
    }

    let manifest = read_manifest(&dir);

    let is_interrupted = match &manifest {
        Some(m) => {
            m.status == "active" && ow_db::storage::meeting_folder_name(&m.meeting_id, &meeting_id)
        }
        None => {
            // Orphan spool folder with raw PCM tails or chunk WAVs and no manifest.
            has_non_empty(&dir.join("session_mic.pcm"))
                || has_non_empty(&dir.join("session_loopback.pcm"))
                || count_orphan_chunk_wavs(&dir) > 0
        }
    };
    if !is_interrupted {
        return None;
    }

    let has_mic =
        has_non_empty(&dir.join("session_mic.pcm")) || has_non_empty(&dir.join("session_mic.wav"));
    let has_lb = has_non_empty(&dir.join("session_loopback.pcm"))
        || has_non_empty(&dir.join("session_loopback.wav"));
    let uncommitted = manifest.as_ref().map_or_else(
        || count_orphan_chunk_wavs(&dir),
        |m| m.chunks.iter().filter(|c| !c.committed).count(),
    );

    Some(InterruptedMeeting {
        meeting_id: manifest
            .as_ref()
            .map_or(meeting_id, |m| m.meeting_id.clone()),
        title: manifest
            .as_ref()
            .map(|m| m.title.clone())
            .unwrap_or_else(|| "Recovered meeting".to_owned()),
        spool_dir: dir,
        started_at: manifest
            .as_ref()
            .map(|m| m.started_at.clone())
            .unwrap_or_else(|| Utc::now().to_rfc3339()),
        has_mic_audio: has_mic,
        has_loopback_audio: has_lb,
        uncommitted_chunks: uncommitted,
        remote_asr_used: manifest.as_ref().is_some_and(|m| m.remote_asr_used),
        unavailable: false,
        python: false,
    })
}

/// Clear only finished, local meetings. Snapshot the IDs before the first
/// deletion so pagination cannot skip rows or catch a newly ended capture.
#[derive(Default, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ClearedMeetings {
    pub deleted: Vec<String>,
    pub skipped: usize,
}

pub fn clear_past_meetings(
    folders: &ow_db::storage::MeetingFolders,
    repo: &MeetingsRepository,
    jobs: &crate::refinalize::RefinalizeCoordinator,
    recordings: bool,
) -> MeetingResult<ClearedMeetings> {
    use ow_db::{MeetingFilter, OriginFilter};
    let finished = |status: &str| {
        matches!(
            status,
            "completed" | "ended" | "failed" | "canceled" | "cancelled"
        )
    };
    let mut ids = Vec::new();
    let mut filter = MeetingFilter {
        limit: 500,
        ..Default::default()
    };
    loop {
        let page = repo.list_by_origin(&filter, OriginFilter::LocalOnly)?;
        let count = page.len();
        ids.extend(
            page.into_iter()
                .filter(|m| finished(&m.status))
                .map(|m| m.id),
        );
        if count < filter.limit {
            break;
        }
        filter.offset += count;
    }
    let mut result = ClearedMeetings::default();
    for id in ids {
        let Ok(_claim) = jobs.claim(&id) else {
            result.skipped += 1;
            continue;
        };
        let Some(row) = repo
            .get_by_origin(&id, OriginFilter::LocalOnly)?
            .filter(|m| finished(&m.status))
        else {
            result.skipped += 1;
            continue;
        };
        let dir = row
            .spool_dir
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(Path::new);
        match delete_meeting_with_recordings(folders, repo, &id, dir, recordings) {
            Ok(true) => result.deleted.push(id),
            Ok(false) => result.skipped += 1,
            Err(err) => {
                tracing::warn!(%err, "Could not remove a saved meeting");
                result.skipped += 1;
            }
        }
    }
    if recordings {
        result.skipped += cleanup::purge_retired(folders, repo, jobs)?;
    }
    Ok(result)
}

/// Rename inside the recording's own parent first. A failed database
/// transaction restores the original folder, including all recovery evidence.
pub fn delete_local_meeting(
    folders: &ow_db::storage::MeetingFolders,
    repo: &MeetingsRepository,
    id: &str,
    dir: Option<&Path>,
) -> MeetingResult<bool> {
    let Some(dir) = dir else {
        return Ok(repo.delete(id)?);
    };
    if !folders.allows(id, dir) {
        return Err(MeetingError::Validation(
            "This recording is outside its assigned meetings folder.".into(),
        ));
    }
    if !dir.try_exists()? {
        // A missing drive cannot prove that a recording was removed. Keep
        // the ownership row so it can still be found after reconnection.
        if !dir.parent().is_some_and(|root| plain(root, true)) {
            return Err(MeetingError::Capture(RECONNECT.into()));
        }
        return Ok(repo.delete(id)?);
    }
    if !plain(dir, true) {
        return Err(MeetingError::Validation(
            "The saved meeting folder is unavailable.".into(),
        ));
    }
    let tombstone = dir.with_file_name(format!(".deleting-{id}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::rename(dir, &tombstone)?;
    // A rename can retain a months-old mtime. Start the one-hour grace
    // period before the DB commit, even when the original folder was old.
    let commit = std::fs::set_times(
        &tombstone,
        std::fs::FileTimes::new().set_modified(std::time::SystemTime::now()),
    )
    .map_err(MeetingError::from)
    .and_then(|()| Ok(repo.delete(id)?));
    if !matches!(commit, Ok(true)) {
        if dir.symlink_metadata().is_ok() || std::fs::rename(&tombstone, dir).is_err() {
            return Err(MeetingError::Capture(format!(
                "Could not delete the meeting. The recording is still at {}.",
                tombstone.display()
            )));
        }
        return commit;
    }
    if let Err(err) = std::fs::remove_dir_all(&tombstone) {
        tracing::warn!(%err, "Could not remove retired meeting files");
    }
    Ok(true)
}

/// Salvage raw crash-interrupted PCM16 tails (`session_mic.pcm`, `session_loopback.pcm`)
/// into playable WAV files (`session_mic.wav`, `session_loopback.wav`).
pub fn salvage_pcm_tails(
    spool_dir: &Path,
    sample_rate: u32,
) -> MeetingResult<(Option<PathBuf>, Option<PathBuf>)> {
    salvage_tracks(spool_dir, sample_rate, read_manifest(spool_dir).as_ref())
}

fn salvage_tracks(
    spool_dir: &Path,
    sample_rate: u32,
    manifest: Option<&SpoolManifest>,
) -> MeetingResult<(Option<PathBuf>, Option<PathBuf>)> {
    let salvage = |channel: AudioChannel| -> MeetingResult<Option<PathBuf>> {
        let name = channel.wire_name();
        let pcm = spool_dir.join(format!("session_{name}.pcm"));
        let wav = spool_dir.join(format!("session_{name}.wav"));
        let minimum = manifest.map_or(0, |m| m.registered_samples(channel));
        // The normal capture seal rejects a truncated session. Don't publish
        // that same short track on retry or replace a previously complete WAV.
        let saved = if plain(&wav, false) {
            SessionWav::open(&wav)
                .ok()
                .filter(|s| s.rate == sample_rate)
                .map_or(0, |s| s.samples as u64)
        } else {
            0
        };
        if plain(&pcm, false) {
            let input = std::fs::File::open(pcm)?;
            let bytes = input.metadata()?.len();
            if bytes >= 2 && bytes / 2 >= minimum.max(saved) {
                write_pcm_stream(&wav, input, bytes, sample_rate)?;
                return Ok(Some(wav));
            }
        }
        if saved > 0 && saved >= minimum {
            return Ok(Some(wav));
        }
        // Recovery can still reconstruct this channel from the indexed WAVs.
        Ok(None)
    };
    Ok((salvage(AudioChannel::Me)?, salvage(AudioChannel::Others)?))
}

/// Reconcile orphan chunk WAVs in `<spool_dir>/chunks/` when `manifest.json` is missing or incomplete.
#[must_use]
pub fn reconcile_orphan_wavs(spool_dir: &Path) -> Vec<(AudioChannel, PathBuf)> {
    let chunks_dir = spool_dir.join("chunks");
    if !plain(&chunks_dir, true) {
        return Vec::new();
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&chunks_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("wav") && plain(p, false))
        .collect();
    files.sort();

    files
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ch = if name.starts_with("loopback") {
                AudioChannel::Others
            } else {
                AudioChannel::Me
            };
            (ch, path)
        })
        .collect()
}

/// Like concat_channel_chunks_to_wav, rebuild only a missing track. Use
/// registered timestamps for gaps, and actual sample counts for orphan WAVs.
/// Only open files discovered in the local chunks folder, never manifest paths.
fn rebuild_track(
    dir: &Path,
    channel: AudioChannel,
    chunks: &[(AudioChannel, PathBuf)],
    manifest: Option<&SpoolManifest>,
    cancel: &CancellationToken,
) -> MeetingResult<Option<PathBuf>> {
    let name = channel.wire_name();
    let registered: std::collections::HashMap<_, _> = manifest
        .into_iter()
        .flat_map(|m| &m.chunks)
        .filter(|r| r.channel == name)
        .map(|r| (dir.join(&r.path), r))
        .collect();
    let mut files: Vec<_> = chunks
        .iter()
        .filter(|(ch, _)| *ch == channel)
        .map(|(_, path)| (path, registered.get(path).copied()))
        .collect();
    if files.iter().filter(|(_, record)| record.is_some()).count() < registered.len() {
        return Err(MeetingError::Capture(format!(
            "Missing {name} audio chunks. The original transcript was kept."
        )));
    }
    if files.is_empty() {
        if has_non_empty(&dir.join(format!("session_{name}.wav"))) {
            return Err(MeetingError::Capture(format!(
                "Cannot recover the {name} recording. The original transcript was kept."
            )));
        }
        return Ok(None);
    }
    files.sort_by(|a, b| {
        a.1.map_or(f64::INFINITY, |r| r.start_s)
            .total_cmp(&b.1.map_or(f64::INFINITY, |r| r.start_s))
    });
    let origin = files[0].1.map_or(0., |r| r.start_s);
    let mut tmp = tempfile::tempfile_in(dir)?;
    let mut cursor = 0u64;
    for (path, record) in files {
        cancel.check()?;
        let mut wav = SessionWav::open(path)?;
        if wav.rate != TARGET_SAMPLE_RATE {
            return Err(MeetingError::Capture(format!(
                "Unexpected sample rate in {}",
                path.display()
            )));
        }
        if record.is_some_and(|r| r.sample_count != wav.samples) {
            return Err(MeetingError::Capture(format!(
                "Recorded audio changed for {}.",
                path.display()
            )));
        }
        let offset = record.map_or(cursor, |r| session_offset(origin, r.start_s, cursor));
        if offset > cursor {
            if offset > u64::from(u32::MAX) / 2 {
                return Err(MeetingError::Capture(
                    "Meeting gap exceeds the WAV size limit.".into(),
                ));
            }
            // A forward seek followed by a write fills the gap with silence.
            tmp.seek(SeekFrom::Start(offset * 2))?;
            cursor = offset;
        }
        let window = TARGET_SAMPLE_RATE as usize * 25;
        for start in (0..wav.samples).step_by(window) {
            cancel.check()?;
            tmp.write_all(&wav.read(start..(start + window).min(wav.samples))?)?;
        }
        cursor += wav.samples as u64;
    }
    tmp.rewind()?;
    let target = dir.join(format!("session_{name}.wav"));
    write_pcm_stream(&target, tmp, cursor * 2, TARGET_SAMPLE_RATE)?;
    Ok(Some(target))
}

/// Headlessly finalize an interrupted meeting strictly on this computer (`a25-remote-meeting-consent`).
///
/// Salvages PCM tails into WAVs, transcribes uncommitted chunks (or salvaged session WAVs)
/// using the local `asr_worker`, persists the recovered transcript & `"ended"` status to
/// `ow-db`, and marks `manifest.json` as `"recovered"`.
pub fn finalize_recovered_meeting(
    interrupted: &InterruptedMeeting,
    repo: Arc<MeetingsRepository>,
    asr_worker: &MeetingAsrWorker,
    cancel: &CancellationToken,
) -> MeetingResult<RecoveryOutcome> {
    recover_with_optional_speech(interrupted, repo, Some(asr_worker), cancel)
}

pub const RECONNECT: &str = "Reconnect the meeting recordings drive and choose Retry.";

fn require_recording_folder(item: &InterruptedMeeting) -> MeetingResult<()> {
    if item.unavailable || !plain(&item.spool_dir, true) {
        return Err(MeetingError::Capture(RECONNECT.into()));
    }
    Ok(())
}

/// Preserve audio and already committed speech even in an installation without
/// a local recognizer. A previous grant for live speech never covers saved audio.
pub fn recover_with_optional_speech(
    interrupted: &InterruptedMeeting,
    repo: Arc<MeetingsRepository>,
    asr_worker: Option<&MeetingAsrWorker>,
    cancel: &CancellationToken,
) -> MeetingResult<RecoveryOutcome> {
    cancel.check()?;
    require_recording_folder(interrupted)?;
    let dir = &interrupted.spool_dir;
    let manifest = read_manifest(dir);
    let (mut mic_wav, mut lb_wav) = if interrupted.python {
        (None, None)
    } else {
        salvage_tracks(dir, TARGET_SAMPLE_RATE, manifest.as_ref())?
    };
    if !interrupted.python && (mic_wav.is_none() || lb_wav.is_none()) {
        let chunks = reconcile_orphan_wavs(dir);
        for (track, channel) in [
            (&mut mic_wav, AudioChannel::Me),
            (&mut lb_wav, AudioChannel::Others),
        ] {
            if track.is_none() {
                *track = rebuild_track(dir, channel, &chunks, manifest.as_ref(), cancel)?;
            }
        }
    }

    let store = match MeetingStateStore::open_from_db(Arc::clone(&repo), &interrupted.meeting_id) {
        Ok(s) => s,
        Err(MeetingError::NotFound(_)) if !interrupted.python => {
            let mut initial = MeetingState::new(&interrupted.meeting_id, &interrupted.title);
            initial.started_at.clone_from(&interrupted.started_at);
            let s = MeetingStateStore::new(initial, Some(Arc::clone(&repo)));
            s.ensure_persisted(
                Some(&interrupted.spool_dir.to_string_lossy()),
                Some("local-recovery"),
            )?;
            s
        }
        Err(error) => return Err(error),
    };

    // Retain unknown imported fields before a transcript replacement serializes
    // the modeled state. A retry can never reconstruct dropped capture blocks.
    let row = repo
        .get(&interrupted.meeting_id)?
        .ok_or_else(|| MeetingError::NotFound(interrupted.meeting_id.clone()))?;
    let original = row
        .state_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    let incomplete = original
        .as_ref()
        .is_some_and(|value| value["capture"]["audio_incomplete"].as_bool() == Some(true));
    // Decode both restored tracks together so that cross-channel echo removal still works.
    let recovered_segs: Vec<StoredSegment> = if interrupted.python {
        let tracks = python::recover(interrupted, &repo, &store, asr_worker, cancel)?;
        mic_wav = tracks.mic;
        lb_wav = tracks.system;
        tracks.segments
    } else if let Some(asr_worker) = asr_worker
        && (mic_wav.is_some() || lb_wav.is_some())
    {
        let mut outcome = asr_worker.redecode_saved(
            &store,
            mic_wav.as_deref(),
            lb_wav.as_deref(),
            cancel,
            |_| {},
        )?;
        cancel.check()?;
        require_recording_folder(interrupted)?;
        if !outcome.guarded_discarded && !outcome.segments.is_empty() {
            outcome.commit_saved(&store)?
        } else {
            store.segments()
        }
    } else {
        store.segments()
    };

    if !interrupted.python {
        store.repair();
    }
    // Only retire the spool after a successful database commit. A later
    // retry must never add the waiting time to the original recording.
    let now = Utc::now();
    let ended_at = row.ended_at.unwrap_or(now);
    let mut state = store.snapshot();
    state.status = "ended".into();
    state.ended_at = Some(ended_at.to_rfc3339());
    state.seq = state.seq.saturating_add(1);
    state.finalization.status = "complete".into();
    state.finalization.headline = "Recovered meeting ready".into();
    state.finalization.detail = if asr_worker.is_none() {
        "Recovered the recording and any existing transcript without transcribing saved audio."
            .into()
    } else if interrupted.remote_asr_used {
        "Recovered locally on this computer.".into()
    } else {
        "Recovered from interrupted spool.".into()
    };
    state.finalization.updated_at = now.to_rfc3339();
    if incomplete {
        state.status = "failed".into();
        state.finalization.status = "incomplete".into();
        state.finalization.headline = "Partial meeting recovered".into();
        state.finalization.detail =
            "Some audio was not recorded. The available recording and transcript were kept.".into();
    }
    for step in &mut state.finalization.steps {
        if matches!(step.status.as_str(), "running" | "pending") {
            step.status = "skipped".into();
        }
    }
    // Preserve additional state belonging to imported meetings.
    let mut document = serde_json::to_value(&state)?;
    if let Some(serde_json::Value::Object(original)) = original
        && let Some(current) = document.as_object_mut()
    {
        for (key, value) in original {
            // Older Python cards and notes can have a schema we cannot round-trip.
            // Recovery only updates the lifecycle fields in those documents.
            if interrupted.python
                && !matches!(
                    key.as_str(),
                    "status" | "ended_at" | "seq" | "finalization" | "meeting_id"
                )
            {
                current.insert(key, value);
            } else {
                current.entry(key).or_insert(value);
            }
        }
    }
    cancel.check()?;
    require_recording_folder(interrupted)?;
    if interrupted.python {
        repo.finish_python_recovery(
            &row,
            &state.status,
            ended_at,
            &document.to_string(),
            crate::state::segment_inputs(&row.id, &recovered_segs),
        )?;
    } else {
        repo.update(
            &row.id,
            ow_db::MeetingUpdate {
                status: Some(state.status.clone()),
                ended_at: Some(Some(ended_at)),
                state_json: Some(Some(document.to_string())),
                ..Default::default()
            },
        )?;
    }

    // Mark spool manifest as recovered so startup does not prompt again.
    let manifest_path = interrupted.spool_dir.join("manifest.json");
    let mut manifest = manifest.unwrap_or_else(|| SpoolManifest {
        meeting_id: interrupted.meeting_id.clone(),
        title: interrupted.title.clone(),
        status: "recovered".to_owned(),
        sample_rate: TARGET_SAMPLE_RATE,
        started_at: interrupted.started_at.clone(),
        updated_at: Utc::now().to_rfc3339(),
        remote_asr_used: interrupted.remote_asr_used,
        chunks: Vec::new(),
    });
    manifest.status = "recovered".to_owned();
    manifest.updated_at = Utc::now().to_rfc3339();
    for ch in &mut manifest.chunks {
        ch.committed = true;
    }
    crate::capture::atomic_write_text(&manifest_path, &serde_json::to_string_pretty(&manifest)?)?;

    Ok(RecoveryOutcome {
        meeting_id: interrupted.meeting_id.clone(),
        salvaged_mic_wav: mic_wav,
        salvaged_loopback_wav: lb_wav,
        recovered_segments: recovered_segs.len(),
        kept_local_only: true,
    })
}

fn has_non_empty(path: &Path) -> bool {
    plain(path, false) && std::fs::metadata(path).is_ok_and(|m| m.len() >= 2)
}

fn count_orphan_chunk_wavs(spool_dir: &Path) -> usize {
    reconcile_orphan_wavs(spool_dir).len()
}
