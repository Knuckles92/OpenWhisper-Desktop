//! Map saved local rows to the public OpenWhisper record schema. Never
//! serialize a database row wholesale: app context, tokens and paths stay local.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::fts::parse_utc;
use serde_json::{Value, json};

use crate::error::{DbError, DbResult};
use crate::history::{HistoryEntry, NewHistoryEntry};
use crate::meetings::{Meeting, MeetingsRepository};

pub struct RecordExport {
    pub manifest: Value,
    pub files: BTreeMap<String, PathBuf>,
}

pub fn dictation(entry: &HistoryEntry, include_audio: bool) -> RecordExport {
    let mut files = BTreeMap::new();
    let mut audio = None;
    if include_audio
        && let Some(path) = entry.audio_path.as_deref().map(Path::new)
        && path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
    {
        let name = "audio/recording.wav";
        files.insert(name.to_owned(), path.to_path_buf());
        audio = Some(name);
    }
    let size = files
        .values()
        .next()
        .and_then(|p| p.metadata().ok())
        .map(|m| m.len());
    let manifest = json!({
        "kind":"dictation","format":1,
        "entry":{
            "id":entry.id, "text":entry.effective_text(), "raw_text":entry.raw_text,
            "timestamp":entry.created_at.to_rfc3339(), "model":entry.model.as_deref().unwrap_or_default(),
            "transcription_time":null, "audio_duration":entry.duration_ms.map(|ms|ms as f64/1000.0),
            "file_size":size, "cleanup_provider":null,"cleanup_model":null,
            "source_name":entry.source_name(),"title":entry.title
        },
        "entry_ext":{"entry_kind":entry.source,"cleaned_text":entry.cleaned_text,"language":entry.language},
        "audio":audio
    });
    RecordExport { manifest, files }
}

/// Read Python's entry/entry_ext envelope and older, flat Rust records.
pub fn restored_dictation(id: &str, record: &Value) -> DbResult<NewHistoryEntry> {
    let entry = record.get("entry").unwrap_or(record);
    let ext = record.get("entry_ext").unwrap_or(entry);
    if entry["id"].as_str().is_some_and(|value| value != id)
        || record["kind"]
            .as_str()
            .is_some_and(|kind| kind != "dictation")
    {
        return Err(DbError::Validation(
            "The dictation does not match the requested record.".into(),
        ));
    }
    let text = entry["text"].as_str();
    let raw = entry["raw_text"]
        .as_str()
        .or(text)
        .ok_or_else(|| DbError::Validation("Missing dictation text.".into()))?;
    let cleaned = ext["cleaned_text"]
        .as_str()
        .or_else(|| text.filter(|s| *s != raw));
    let date = entry["timestamp"]
        .as_str()
        .or(entry["created_at"].as_str())
        .and_then(parse_utc);
    let duration = entry["duration_ms"].as_i64().or_else(|| {
        entry["audio_duration"]
            .as_f64()
            .map(|v| (v * 1000.).round() as i64)
    });
    Ok(NewHistoryEntry {
        id: Some(id.to_owned()),
        created_at: date,
        raw_text: raw.to_owned(),
        cleaned_text: cleaned.map(str::to_owned),
        show_original: text == Some(raw) && cleaned.is_some_and(|s| !s.is_empty() && s != raw),
        title: entry["title"].as_str().map(str::to_owned),
        metadata_json: entry["source_name"]
            .as_str()
            .map(|label| json!({"source_name": label}).to_string()),
        source: Some(ext["entry_kind"].as_str().unwrap_or("dictation").to_owned()),
        duration_ms: duration,
        engine: entry["engine"].as_str().map(str::to_owned),
        model: entry["model"].as_str().map(str::to_owned),
        language: ext["language"].as_str().map(str::to_owned),
        tags: entry["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        ..Default::default()
    })
}

pub fn meeting(
    repo: &MeetingsRepository,
    m: &Meeting,
    include_audio: bool,
) -> DbResult<RecordExport> {
    if m.ended_at.is_none()
        || matches!(
            m.status.as_str(),
            "starting" | "active" | "paused" | "ending" | "finalizing"
        )
    {
        return Err(DbError::Validation(
            "Only finished meetings can be shared.".into(),
        ));
    }
    let mut files = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    if include_audio
        && let Some(dir) = m.spool_dir.as_deref().map(Path::new)
        && !crate::backup::is_symlink_or_reparse(dir)
    {
        for (local, name) in [
            ("session_mic.wav", "mic_session.wav"),
            ("session_loopback.wav", "loopback_session.wav"),
            ("mic_session.wav", "mic_session.wav"),
            ("loopback_session.wav", "loopback_session.wav"),
            ("meeting-mix.wav", "mix_session.wav"),
            ("mic.wav", "mic_session.wav"),
            ("loopback.wav", "loopback_session.wav"),
        ] {
            let path = dir.join(local);
            let key = format!("audio/{name}");
            if crate::backup::is_regular_file(&path) && !files.contains_key(&key) {
                sizes.insert(key.clone(), path.metadata()?.len());
                files.insert(key, path);
            }
        }
        for path in crate::meeting_screenshots::files(m) {
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = format!("audio/{name}");
            sizes.insert(key.clone(), path.metadata()?.len());
            files.insert(key, path);
        }
    }
    let segments: Vec<_> = repo
        .list_segments(&m.id)?
        .iter()
        .map(|s| {
            json!({
                "id":s.id,"meeting_id":m.id,"channel":s.channel,"start_s":s.start_ms as f64/1000.,
                "end_s":s.end_ms as f64/1000., "text":s.text,"speaker_participant_id":s.speaker_id,
                "speaker_pinned":s.speaker_pinned,"created_at":s.created_at.to_rfc3339()
            })
        })
        .collect();
    let participants:Vec<_> = repo.list_speakers(&m.id)?.iter().map(|s| json!({
        "id":s.id,"meeting_id":m.id,"display_name":s.display_name,"kind":s.role,
        "is_provisional":s.is_provisional,"created_at":s.created_at,"updated_at":s.updated_at
    })).collect();
    let state_items:Vec<_> = repo.list_cards(&m.id)?.iter().map(|c|json!({
        "id":c.id,"meeting_id":m.id,"card":c.card_type,"text":c.body,"data_json":c.data_json,
        "status":c.status,"author_type":c.author_type,"pinned":c.pinned,"revision":c.revision,
        "evidence_json":c.evidence_json,"created_at":c.created_at,"updated_at":c.updated_at
    })).collect();
    let questions:Vec<_> = repo.list_questions(&m.id,None)?.iter().map(|q|json!({
        "id":q.id,"meeting_id":m.id,"text":q.question,"status":q.status,"answer_text":q.answer_text,
        "answer_source":q.answer_source,"answer_confidence":q.answer_confidence,
        "suggested_answer_text":q.suggested_answer,"evidence_json":q.evidence_json,"asked_at":q.asked_at,
        "resolved_at":q.resolved_at,"resolved_by":q.resolved_by
    })).collect();
    let manifest = json!({
        "kind":"meeting","format":1,"update":false,"files":sizes,
        "session":{"id":m.id,"title":m.title,"started_at":m.started_at,"ended_at":m.ended_at,
            "status":if m.status == "failed" {"failed"} else {"ended"},"paused_total_s":m.paused_total_ms as f64/1000.,
            "asr_model":m.asr_model,"agent_provider":m.agent_provider,"agent_model":m.agent_model,"state_json":m.state_json},
        "segments":segments,"participants":participants,"state_items":state_items,"questions":questions,
        "chunks":[],"events":[],"notes":m.notes,"summary":m.summary
    });
    Ok(RecordExport { manifest, files })
}
