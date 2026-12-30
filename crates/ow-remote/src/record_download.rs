//! Bring back dictations from the paired host. Fetch only records missing
//! locally, and stream their recordings to disk without holding a whole batch.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use ow_core::host_records::HostedKind;
use ow_core::meeting_audio::{MeetingChunk, MixMeeting};
use ow_core::meeting_screenshots::{self, MeetingScreenshot};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::records::{
    BroughtBackRecord, MAX_MANIFEST_BYTES, MAX_RECORD_BYTES, MAX_RECORD_FILES,
    RECORD_MANIFEST_FILE, safe_name, safe_record_id,
};
use crate::wire::RECORD_CHUNK_BYTES;
use crate::{RemoteConnection, RemoteError};

type Result<T> = std::result::Result<T, RemoteError>;

fn invalid(reason: &str) -> RemoteError {
    RemoteError::Protocol(reason.into())
}

pub(crate) async fn summaries(
    conn: &RemoteConnection,
    kind: HostedKind,
    query: &str,
    limit: usize,
) -> Result<Vec<Value>> {
    let limit = limit.clamp(1, 500);
    let mut reply = conn.request(
            "records_list",
            json!({"kind":kind.name(),"query":query.chars().take(200).collect::<String>(),"limit":limit}),
            &[],
            Some(Duration::from_secs(8)),
        ).await?;
    let Value::Array(mut rows) = reply["records"].take() else {
        return Err(invalid("Invalid record list."));
    };
    if rows.len() > limit {
        return Err(invalid("Too many records."));
    }
    let mut seen = BTreeSet::new();
    let mut items = Vec::with_capacity(rows.len());
    for item in rows.drain(..) {
        let id = safe_record_id(item["id"].as_str().unwrap_or_default())?;
        if seen.insert(id) {
            items.push(item);
        }
    }
    Ok(items)
}

async fn list(conn: &RemoteConnection) -> Result<Vec<String>> {
    Ok(summaries(conn, HostedKind::Dictation, "", 500)
        .await?
        .into_iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect())
}

fn index(opened: &Value, kind: HostedKind) -> Result<BTreeMap<String, u64>> {
    let dictation = kind == HostedKind::Dictation;
    let max_files = if dictation {
        2
    } else {
        MAX_RECORD_FILES as usize
    };
    let entries = opened["files"]
        .as_array()
        .filter(|v| v.len() <= max_files)
        .ok_or_else(|| invalid("Invalid record file list."))?;
    let mut files = BTreeMap::new();
    let mut total = 0u64;
    for entry in entries {
        let name = safe_name(entry["name"].as_str().unwrap_or_default())?;
        let size = entry["size"]
            .as_u64()
            .ok_or_else(|| invalid("Invalid file size."))?;
        total = total.saturating_add(size);
        if total > MAX_RECORD_BYTES
            || (name == RECORD_MANIFEST_FILE && size > MAX_MANIFEST_BYTES)
            || (dictation
                && name != RECORD_MANIFEST_FILE
                && !name.to_ascii_lowercase().ends_with(".wav"))
            || files.insert(name, size).is_some()
        {
            return Err(invalid("Unexpected record attachment."));
        }
    }
    if !files.contains_key(RECORD_MANIFEST_FILE) {
        return Err(invalid("Missing record manifest."));
    }
    Ok(files)
}

async fn fetch(
    conn: &RemoteConnection,
    kind: HostedKind,
    id: &str,
    name: &str,
    size: u64,
    dest: &mut (impl AsyncWrite + Unpin),
) -> Result<()> {
    let mut offset = 0;
    loop {
        let chunk = conn
            .request(
                "records_fetch",
                json!({
                    "kind":kind.name(),"record_id":id,"name":name,"offset":offset,
                }),
                &[],
                None,
            )
            .await?;
        let data = chunk["data"]
            .as_str()
            .ok_or_else(|| invalid("Missing record data."))?;
        let decoded = STANDARD
            .decode(data)
            .map_err(|_| invalid("Invalid record chunk base64."))?;
        let end = offset + decoded.len() as u64;
        if chunk["offset"] != offset
            || chunk["size"] != size
            || end > size
            || decoded.len() > RECORD_CHUNK_BYTES
            || (decoded.is_empty() && end < size)
            || chunk["eof"] != (end == size)
        {
            return Err(invalid("Invalid record file offset or size."));
        }
        dest.write_all(&decoded).await?;
        if end == size {
            dest.flush().await?;
            return Ok(());
        }
        offset = end;
    }
}

pub(crate) struct Download {
    pub manifest: Value,
    raw: Vec<u8>,
    pub audio: Option<(String, u64)>,
    pub chunks: Vec<MeetingChunk>,
    pub screenshots: Vec<(String, u64)>,
}

impl Download {
    pub(crate) fn manifest_digest(&self) -> String {
        crate::records::sha256_bytes(&self.raw)
    }
}

pub(crate) async fn download(
    conn: &RemoteConnection,
    kind: HostedKind,
    id: &str,
) -> Result<Download> {
    let opened = conn
        .request(
            "records_open",
            json!({"kind":kind.name(),"record_id":id}),
            &[],
            None,
        )
        .await?;
    let files = index(&opened, kind)?;
    let mut raw = Vec::new();
    fetch(
        conn,
        kind,
        id,
        RECORD_MANIFEST_FILE,
        files[RECORD_MANIFEST_FILE],
        &mut raw,
    )
    .await?;
    let manifest: Value =
        serde_json::from_slice(&raw).map_err(|_| invalid("Invalid record manifest."))?;
    let (audio, chunks) = match kind {
        HostedKind::Dictation => (dictation_audio(id, &manifest, &files)?, Vec::new()),
        HostedKind::Meeting => match meeting_audio(id, &manifest, |name| files.get(name).copied())?
        {
            Some(MeetingPreview::Track(name, size)) => (Some((name, size)), Vec::new()),
            Some(MeetingPreview::Chunks(parts)) => (None, parts),
            None => (None, Vec::new()),
        },
    };
    let screenshots = files
        .into_iter()
        .filter(|(name, size)| {
            kind == HostedKind::Meeting
                && MeetingScreenshot::from_member(name).is_some()
                && (45..=meeting_screenshots::MAX_BYTES).contains(size)
                && manifest["files"][name] == *size
        })
        .collect();
    Ok(Download {
        screenshots,
        chunks,
        manifest,
        raw,
        audio,
    })
}

/// Only files named and sized in the same record export may reach the
/// staging directory. The viewer performs a full decode on opening.
pub(crate) async fn save_screenshots(
    conn: &RemoteConnection,
    id: &str,
    doc: &Download,
    folder: &Path,
) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if doc.screenshots.is_empty() {
        return Err(invalid("The meeting screenshots are no longer available."));
    }
    for (member, size) in &doc.screenshots {
        let shot = MeetingScreenshot::from_member(member)
            .ok_or_else(|| invalid("Invalid screenshot name."))?;
        let path = folder.join(format!("snap-{:09}-{}.png", shot.seconds, shot.id));
        let mut file = tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .await?;
        fetch(conn, HostedKind::Meeting, id, member, *size, &mut file).await?;
        file.rewind().await?;
        let mut header = [0; meeting_screenshots::HEADER_BYTES];
        file.read_exact(&mut header).await?;
        if !meeting_screenshots::valid_header(&header, *size) {
            return Err(invalid("Invalid meeting screenshot."));
        }
    }
    Ok(())
}

/// Direct WAV members referenced by this session only. Never turn a partial
/// export, a sidecar, a cached mix or a filename from a different meeting into audio.
fn meeting_chunks(
    id: &str,
    doc: &Value,
    size: impl Fn(&str) -> Option<u64>,
) -> Option<Vec<MeetingChunk>> {
    if doc["kind"] != "meeting" || doc["session"]["id"] != id {
        return None;
    }
    let rows = doc["chunks"].as_array()?;
    if rows.is_empty() || rows.len() >= MAX_RECORD_FILES as usize {
        return None;
    }
    let mut parts = Vec::with_capacity(rows.len());
    let mut names = BTreeSet::new();
    for row in rows {
        if row.get("meeting_id").is_some_and(|owner| owner != id) {
            return None;
        }
        let part = MeetingChunk {
            id: row["id"].as_i64()?,
            name: row["file_path"].as_str()?.to_owned(),
            start_s: row["start_s"].as_f64()?,
            duration_s: row["duration_s"].as_f64()?,
        };
        if !part.valid() || !names.insert(part.name.to_ascii_lowercase()) {
            return None;
        }
        let member = format!("audio/{}", part.name);
        let bytes = size(&member)?;
        if !wav_size(bytes) || doc["files"][member] != bytes {
            return None;
        }
        parts.push(part);
    }
    Some(parts)
}

/// A standard RIFF header has a 32-bit chunk size after its first eight bytes.
pub(crate) fn wav_size(size: u64) -> bool {
    (12..=u64::from(u32::MAX) + 8).contains(&size)
}

pub(crate) async fn mix_download(
    conn: &RemoteConnection,
    id: &str,
    doc: Download,
    render: MixMeeting,
) -> Result<tempfile::TempPath> {
    let spool = tempfile::tempdir()?;
    for part in &doc.chunks {
        let name = format!("audio/{}", part.name);
        let size = doc.manifest["files"][&name]
            .as_u64()
            .ok_or_else(|| invalid("Missing meeting audio size."))?;
        let mut file = tokio::fs::File::create_new(spool.path().join(&part.name)).await?;
        fetch(conn, HostedKind::Meeting, id, &name, size, &mut file).await?;
    }
    tokio::task::spawn_blocking(move || {
        let output = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile()?
            .into_temp_path();
        render(spool.path(), &doc.chunks, &output).map_err(RemoteError::InvalidInput)?;
        Ok(output)
    })
    .await
    .map_err(|e| invalid(&e.to_string()))?
}

pub(crate) enum MeetingPreview {
    Track(String, u64),
    Chunks(Vec<MeetingChunk>),
}

/// Prefer an existing mix. With both channels, use the same aligned chunks
/// as local playback so choosing the microphone cannot silence other speakers.
pub(crate) fn meeting_audio(
    id: &str,
    manifest: &Value,
    size: impl Fn(&str) -> Option<u64>,
) -> Result<Option<MeetingPreview>> {
    if manifest["kind"] != "meeting" || manifest["session"]["id"] != id {
        return Err(invalid(
            "The downloaded meeting does not match the requested ID.",
        ));
    }
    let track = |names: &[&str]| {
        names.iter().find_map(|&name| {
            let bytes = size(name)?;
            (wav_size(bytes) && manifest["files"][name] == bytes)
                .then(|| MeetingPreview::Track(name.to_owned(), bytes))
        })
    };
    if let Some(mix) = track(&["audio/mix_session.wav", "audio/meeting-mix.wav"]) {
        return Ok(Some(mix));
    }
    let mic = track(&["audio/mic_session.wav", "audio/session_mic.wav"]);
    let system = track(&["audio/loopback_session.wav", "audio/session_loopback.wav"]);
    if mic.is_some() == system.is_some()
        && let Some(parts) = meeting_chunks(id, manifest, size)
    {
        return Ok(Some(MeetingPreview::Chunks(parts)));
    }
    Ok(mic.or(system))
}

fn dictation_audio(
    id: &str,
    manifest: &Value,
    files: &BTreeMap<String, u64>,
) -> Result<Option<(String, u64)>> {
    let entry = manifest.get("entry").unwrap_or(manifest);
    if !entry.is_object()
        || entry["id"].as_str().is_some_and(|s| s != id)
        || manifest["kind"].as_str().is_some_and(|k| k != "dictation")
    {
        return Err(invalid(
            "The downloaded dictation does not match the requested ID.",
        ));
    }
    let name = match manifest.get("audio") {
        Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.as_str()),
        Some(_) => return Err(invalid("Invalid recording name.")),
        None => files
            .contains_key("recording.wav")
            .then_some("recording.wav"),
    };
    let audio = if let Some(name) = name {
        let size = files
            .get(name)
            .filter(|_| name != RECORD_MANIFEST_FILE)
            .ok_or_else(|| invalid("Missing dictation recording."))?;
        Some((name.to_owned(), *size))
    } else {
        None
    };
    Ok(audio)
}

pub(crate) async fn recording(
    conn: &RemoteConnection,
    kind: HostedKind,
    id: &str,
    name: &str,
    size: u64,
    root: &Path,
) -> Result<tempfile::TempPath> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    tokio::fs::create_dir_all(root).await?;
    let (file, path) = tempfile::Builder::new()
        .prefix("brought-")
        .suffix(".wav")
        .tempfile_in(root)?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    fetch(conn, kind, id, name, size, &mut file).await?;
    file.rewind().await?;
    let mut header = [0; 12];
    file.read_exact(&mut header).await?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Err(invalid("Invalid WAV recording."));
    }
    Ok(path)
}

pub(crate) async fn restore(
    conn: &RemoteConnection,
    root: &Path,
    exists: impl Fn(&str) -> Result<bool>,
    mut save: impl FnMut(&str, &Value, Option<&Path>) -> Result<()>,
) -> Result<()> {
    for id in list(conn).await? {
        if exists(&id)? {
            continue;
        }
        let doc = download(conn, HostedKind::Dictation, &id).await?;
        let audio = match doc.audio {
            Some((name, size)) => Some(
                recording(conn, HostedKind::Dictation, &id, &name, size, root)
                    .await?
                    .keep()
                    .map_err(|e| e.error)?,
            ),
            None => None,
        };
        if let Err(err) = save(&id, &doc.manifest, audio.as_deref()) {
            if let Some(path) = audio {
                let _ = tokio::fs::remove_file(path).await;
            }
            return Err(err);
        }
    }
    Ok(())
}

// Retain the in-memory interface for callers that need the file contents.
pub(crate) async fn collect(conn: &RemoteConnection) -> Result<Vec<BroughtBackRecord>> {
    let mut brought = Vec::new();
    for id in list(conn).await? {
        let doc = download(conn, HostedKind::Dictation, &id).await?;
        let mut files = BTreeMap::from([(RECORD_MANIFEST_FILE.to_owned(), doc.raw)]);
        if let Some((name, size)) = doc.audio {
            let mut content = Vec::new();
            fetch(conn, HostedKind::Dictation, &id, &name, size, &mut content).await?;
            files.insert(name, content);
        }
        brought.push(BroughtBackRecord {
            record_id: id,
            manifest: doc.manifest,
            files,
        });
    }
    Ok(brought)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(v: &Value) -> Result<BTreeMap<String, u64>> {
        super::index(v, HostedKind::Dictation)
    }

    #[test]
    fn chunk_preview_requires_matching_audio_session_and_timing() {
        let doc = json!({"kind":"meeting","session":{"id":"m"},"files":{"audio/a.wav":144},
            "chunks":[{"id":1,"meeting_id":"m","file_path":"a.wav","start_s":0.5,"duration_s":1}]});
        let valid =
            |doc: &Value| meeting_chunks("m", doc, |name| (name == "audio/a.wav").then_some(144));
        assert_eq!(valid(&doc).unwrap()[0].name, "a.wav");
        assert!(meeting_chunks("wrong", &doc, |_| Some(144)).is_none());
        assert!(meeting_chunks("m", &doc, |_| Some(145)).is_none());
        for (key, value) in [
            ("file_path", json!("../a.wav")),
            ("file_path", json!("playback.wav")),
            ("meeting_id", json!("other")),
            ("start_s", json!(-1)),
            ("duration_s", json!(1.0e16)),
        ] {
            let mut bad = doc.clone();
            bad["chunks"][0][key] = value;
            assert!(valid(&bad).is_none());
        }
        let mut repeated = doc.clone();
        repeated["chunks"]
            .as_array_mut()
            .unwrap()
            .push(doc["chunks"][0].clone());
        assert!(valid(&repeated).is_none());
        assert!(wav_size(288_000_044));
        assert!(!wav_size(u64::from(u32::MAX) + 9));
    }

    #[test]
    fn only_a_declared_full_track_of_the_requested_meeting_can_be_played() {
        let record = json!({"kind":"meeting","session":{"id":"abc"},"files":{"audio/mix_session.wav":12,"audio/mic_session.wav":34}});
        let mut files: BTreeMap<String, u64> = BTreeMap::from([
            ("audio/mic_session.wav".into(), 35),
            ("audio/001.wav".into(), 12),
        ]);
        assert!(meeting_audio("other", &record, |n| files.get(n).copied()).is_err());
        assert!(
            meeting_audio("abc", &record, |n| files.get(n).copied())
                .unwrap()
                .is_none()
        );
        files.insert("audio/mix_session.wav".into(), 12);
        assert!(matches!(
            meeting_audio("abc", &record, |n| files.get(n).copied()).unwrap(),
            Some(MeetingPreview::Track(name, 12)) if name == "audio/mix_session.wav"
        ));
    }

    #[test]
    fn both_session_channels_use_the_chunk_timeline_unless_mixed() {
        let mut doc = json!({"kind":"meeting","session":{"id":"m"},
            "files":{"audio/mic_session.wav":144,"audio/loopback_session.wav":144,
                     "audio/a.wav":144,"audio/b.wav":144},
            "chunks":[{"id":1,"file_path":"a.wav","start_s":0.5,"duration_s":1},
                      {"id":2,"file_path":"b.wav","start_s":0.75,"duration_s":1}]});
        let select = |doc: &Value| meeting_audio("m", doc, |n| doc["files"][n].as_u64()).unwrap();
        assert!(matches!(select(&doc), Some(MeetingPreview::Chunks(parts)) if parts.len() == 2));
        doc["files"]["audio/mix_session.wav"] = json!(512);
        assert!(matches!(select(&doc), Some(MeetingPreview::Track(_, 512))));
    }

    #[test]
    fn only_one_manifest_and_one_bounded_recording_are_accepted() {
        let file = |name, size| json!({"name":name,"size":size});
        let doc = file("record.json", 10u64);
        let wav = file("audio/dictation.wav", 1024);
        let valid = json!({"files":[wav,doc]});
        assert_eq!(index(&valid).unwrap()["audio/dictation.wav"], 1024);
        for extra in [
            doc.clone(),
            file("../escape.wav", 1),
            file("clip.txt", 1),
            file("clip.wav", MAX_RECORD_BYTES),
        ] {
            assert!(index(&json!({"files":[doc,extra]})).is_err());
        }
        assert!(index(&json!({"files":[doc,wav,wav]})).is_err());
        assert!(index(&json!({"files":[wav]})).is_err());
    }
}
