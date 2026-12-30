//! Rebuildable SQLite search index for paired computers' committed record folders.
//! The transfer store remains authoritative. Wire IDs are scoped to a computer,
//! and never act as local primary keys or speaker/segment foreign keys.
use std::collections::HashMap;
use std::fs;
use std::time::UNIX_EPOCH;

use chrono::Utc;
use ow_core::host_records::{HostIndexChange, HostedFile, HostedKey, HostedKind};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    Database, DbError, DbResult,
    fts::{count_words, format_utc, parse_utc},
    history::HistoryEntry,
    meetings::{Meeting, MeetingsRepository},
    remote_records::restored_dictation,
};

pub(crate) const MIGRATION: &str = r#"
CREATE TABLE host_record_index (
    kind TEXT NOT NULL,
    owner TEXT NOT NULL,
    record TEXT NOT NULL,
    local_id TEXT NOT NULL UNIQUE,
    stamp TEXT NOT NULL,
    PRIMARY KEY(kind, owner, record)
);
DROP TRIGGER IF EXISTS transcription_history_ref;
DROP TRIGGER IF EXISTS meetings_ref;
"#;

#[derive(Debug)]
pub struct RecordOrigin {
    pub device: String,
    pub name: String,
    pub record: Option<String>,
    pub audio: Option<String>,
}

/// Also understands metadata carried over from Python databases.
pub fn origin(metadata: Option<&str>) -> Option<RecordOrigin> {
    let doc: Value = serde_json::from_str(metadata?).ok()?;
    let id = doc["origin_device_id"].as_str().filter(|s| !s.is_empty())?;
    Some(RecordOrigin {
        device: id.to_owned(),
        name: doc["origin_device_name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Paired computer")
            .into(),
        record: doc["host_record_id"].as_str().map(str::to_owned),
        audio: doc["host_audio"].as_str().map(str::to_owned),
    })
}

/// Look up a host-side deletion in the private mapping, never in incoming JSON.
pub fn source(db: &Database, kind: HostedKind, id: &str) -> DbResult<Option<HostedKey>> {
    db.with_conn(|conn| {
        Ok(conn
            .query_row(
                "SELECT owner, record FROM host_record_index WHERE kind=?1 AND local_id=?2",
                params![kind.name(), id],
                |r| {
                    Ok(HostedKey {
                        kind,
                        owner: r.get(0)?,
                        record: r.get(1)?,
                    })
                },
            )
            .optional()?)
    })
}

fn existing(conn: &Connection, key: &HostedKey) -> DbResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT local_id FROM host_record_index WHERE kind=?1 AND owner=?2 AND record=?3",
            params![key.kind.name(), key.owner, key.record],
            |r| r.get(0),
        )
        .optional()?)
}

/// Returns the affected desktop ID for a notification. Startup scans skip
/// unchanged bundles, without reading their transcripts or audio.
pub fn apply(db: &Database, change: HostIndexChange) -> DbResult<Option<String>> {
    match change {
        HostIndexChange::Stored(file) => store(db, &file, &stamp(&file)?).map(Some),
        HostIndexChange::Removed(key) => db.with_tx(|tx| {
            let Some(id) = existing(tx, &key)? else {
                return Ok(None);
            };
            remove(tx, key.kind, &id)?;
            Ok(Some(id))
        }),
        HostIndexChange::Snapshot(files) => {
            let mut previous = db.with_conn(|conn| {
                let mut stmt =
                    conn.prepare("SELECT kind,owner,record,local_id,stamp FROM host_record_index")?;
                let rows = stmt.query_map([], |r| {
                    let kind = if r.get::<_, String>(0)? == "meeting" {
                        HostedKind::Meeting
                    } else {
                        HostedKind::Dictation
                    };
                    Ok((
                        HostedKey {
                            kind,
                            owner: r.get(1)?,
                            record: r.get(2)?,
                        },
                        (r.get::<_, String>(3)?, r.get::<_, String>(4)?),
                    ))
                })?;
                Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
            })?;
            for file in files {
                let old = previous.remove(&file.key);
                let result = stamp(&file).and_then(|stamp| {
                    if !stamp.is_empty() && old.as_ref().is_some_and(|(_, s)| s == &stamp) {
                        return Ok(());
                    }
                    store(db, &file, &stamp).map(|_| ())
                });
                if let Err(err) = result {
                    // One damaged or unreadable backup must not block other records.
                    tracing::warn!(%err,"Skipping an unreadable paired record");
                    if let Some((id, _)) = old {
                        db.with_tx(|tx| remove(tx, file.key.kind, &id))?;
                    }
                }
            }
            if !previous.is_empty() {
                db.with_tx(|tx| {
                    for (key, (id, _)) in previous {
                        remove(tx, key.kind, &id)?;
                    }
                    Ok(())
                })?;
            }
            Ok(None)
        }
    }
}

fn stamp(file: &HostedFile) -> DbResult<String> {
    let meta = file.manifest.symlink_metadata()?;
    if !meta.is_file() || meta.len() > 256 << 20 {
        return Err(DbError::Validation(
            "Invalid paired record manifest.".into(),
        ));
    }
    Ok(meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|t| format!("{}:{}", t.as_nanos(), meta.len()))
        .unwrap_or_default())
}

fn remove(tx: &Transaction<'_>, kind: HostedKind, id: &str) -> DbResult<()> {
    let (table, annotation) = match kind {
        HostedKind::Dictation => ("transcription_history", "transcription"),
        HostedKind::Meeting => ("meetings", "meeting"),
    };
    // Foreign keys cascade into the transcript and FTS delete triggers.
    tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), [id])?;
    tx.execute(
        "DELETE FROM record_annotations WHERE record_kind=?1 AND record_id=?2",
        params![annotation, id],
    )?;
    tx.execute("DELETE FROM host_record_index WHERE local_id=?1", [id])?;
    Ok(())
}

fn store(db: &Database, file: &HostedFile, stamp: &str) -> DbResult<String> {
    db.with_tx(|tx| store_tx(tx, file, stamp))
}

/// Index the converted rows while the database is still private to the
/// restore stage. The desktop sees the same keys at the first launch.
pub(crate) fn index_staged(tx: &Transaction<'_>, file: &HostedFile) -> DbResult<()> {
    let local = store_tx(tx, file, &stamp(file)?)?;
    // Host annotations stay local and follow the newly allocated database ID.
    let kind = match file.key.kind {
        HostedKind::Dictation => "transcription",
        HostedKind::Meeting => "meeting",
    };
    tx.execute(
        "UPDATE record_annotations SET record_id=?1 WHERE record_kind=?2 AND record_id=?3",
        params![local, kind, file.key.record],
    )?;
    Ok(())
}

fn store_tx(tx: &Transaction<'_>, file: &HostedFile, stamp: &str) -> DbResult<String> {
    let key = &file.key;
    let doc: Value = serde_json::from_slice(&fs::read(&file.manifest)?)?;
    if doc["kind"] != key.kind.name()
        || [&doc, &doc["entry"], &doc["session"]]
            .iter()
            .any(|v| v.get("id").is_some_and(|id| id != &key.record))
    {
        return Err(DbError::Validation(
            "The bundle does not match its record folder.".into(),
        ));
    }
    // Only persist public display fields. An absolute path, token, claimed
    // device ID or another computer's speaker IDs must never be used here.
    let audio = doc["audio"].as_str().filter(|s| {
        s.strip_prefix("audio/").is_some_and(|name| {
            !name.contains(['/', '\\', ':']) && name.to_ascii_lowercase().ends_with(".wav")
        })
    });
    let meta = json!({
        "origin_device_id": key.owner,
        "origin_device_name": doc["origin_device_name"].as_str(),
        "source_name": doc["entry"]["source_name"].as_str(),
        "host_record_id": key.record,
        "host_audio": audio,
    })
    .to_string();
    let id = if let Some(id) = existing(tx, key)? {
        remove(tx, key.kind, &id)?;
        id
    } else {
        Uuid::new_v4().to_string()
    };
    let now = format_utc(Utc::now());
    match key.kind {
        HostedKind::Dictation => dictation(tx, &id, &key.record, &doc, &meta, &now)?,
        HostedKind::Meeting => meeting(tx, &id, &doc, &meta, &now)?,
    }
    tx.execute(
        "INSERT INTO host_record_index(kind,owner,record,local_id,stamp) VALUES(?1,?2,?3,?4,?5)",
        params![key.kind.name(), key.owner, key.record, id, stamp],
    )?;
    Ok(id)
}

/// Public fields only, with no path or reference into the local database.
pub fn preview_dictation(record: &str, doc: &Value) -> DbResult<HistoryEntry> {
    let d = restored_dictation(record, doc)?;
    let words = count_words(
        d.cleaned_text
            .as_deref()
            .filter(|v| !d.show_original && !v.trim().is_empty())
            .unwrap_or(&d.raw_text),
    );
    let source = match d.source.as_deref() {
        Some("file" | "upload") => "upload",
        Some("command" | "rewrite") => "command",
        _ => "dictation",
    };
    let created_at = d.created_at.unwrap_or_else(Utc::now);
    Ok(HistoryEntry {
        id: record.to_owned(),
        created_at,
        updated_at: created_at,
        raw_text: d.raw_text,
        cleaned_text: d.cleaned_text,
        show_original: d.show_original,
        title: d.title.filter(|s| !s.trim().is_empty()),
        source: source.into(),
        duration_ms: d.duration_ms,
        word_count: words,
        engine: d.engine,
        model: d.model,
        language: d.language,
        app_name: None,
        window_title: None,
        audio_path: None,
        tags: Vec::new(),
        starred: false,
        archived: false,
        metadata_json: d.metadata_json,
    })
}

fn dictation(
    tx: &Transaction<'_>,
    id: &str,
    record: &str,
    doc: &Value,
    meta: &str,
    now: &str,
) -> DbResult<()> {
    let d = preview_dictation(record, doc)?;
    tx.execute(
        "INSERT INTO transcription_history
            (id,created_at,updated_at,raw_text,cleaned_text,title,source,duration_ms,
                word_count,engine,model,language,metadata_json,show_original)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![
            id,
            format_utc(d.created_at),
            now,
            d.raw_text,
            d.cleaned_text,
            d.title,
            d.source,
            d.duration_ms,
            d.word_count,
            d.engine,
            d.model,
            d.language,
            meta,
            d.show_original
        ],
    )?;
    Ok(())
}

fn millis(v: &Value) -> i64 {
    (v.as_f64().unwrap_or_default().max(0.) * 1000.).round() as i64
}

fn rows<'a>(doc: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    doc[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row.is_object())
}

/// Used for a list card as well as a complete manifest. Never accept paths,
/// credentials, live status, or metadata from the other computer.
pub fn preview_card(id: &str, doc: &Value) -> DbResult<Meeting> {
    let s = doc.get("session").unwrap_or(doc);
    let status = match s["status"].as_str() {
        Some("ended" | "completed") | None => "ended",
        Some("failed") => "failed",
        _ => {
            return Err(DbError::Validation(
                "Only finished meetings can be stored.".into(),
            ));
        }
    };
    let date = |key: &str| s[key].as_str().and_then(parse_utc);
    let start = date("started_at").unwrap_or_else(Utc::now);
    let end = date("ended_at").unwrap_or(start);
    let state = s["state_json"]
        .as_str()
        .and_then(|v| serde_json::from_str::<Value>(v).ok())
        .unwrap_or_default();
    let title = s["title"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| state["title"].as_str())
        .unwrap_or("Untitled meeting");
    let summary = doc["summary"]
        .as_str()
        .or_else(|| state["rolling_summary"].as_str())
        .unwrap_or_default();
    Ok(Meeting {
        id: id.into(),
        title: title.into(),
        status: status.into(),
        started_at: start,
        ended_at: Some(end),
        paused_total_ms: millis(&s["paused_total_s"]),
        notes: doc["notes"].as_str().unwrap_or_default().into(),
        summary: summary.into(),
        asr_model: s["asr_model"].as_str().map(str::to_owned),
        agent_provider: s["agent_provider"].as_str().map(str::to_owned),
        agent_model: s["agent_model"].as_str().map(str::to_owned),
        spool_dir: None,
        state_json: None,
        tags: vec![],
        metadata_json: None,
        created_at: start,
        updated_at: end,
    })
}

/// Reuse the host importer for one checkout. The temporary connection and
/// its child IDs go away with the preview, even on a malformed manifest.
pub fn preview_meeting(doc: &Value) -> DbResult<(Meeting, MeetingsRepository)> {
    let id = doc["session"]["id"]
        .as_str()
        .ok_or_else(|| DbError::Validation("Missing meeting ID.".into()))?;
    let db = Database::in_memory()?;
    db.with_tx(|tx| meeting(tx, id, doc, "{}", &format_utc(Utc::now())))?;
    let repo = MeetingsRepository::new(db);
    let m = repo
        .get(id)?
        .ok_or_else(|| DbError::Validation("Cannot open meeting.".into()))?;
    Ok((m, repo))
}

/// A checkout belongs to a specific pairing. Keep its local ID independent
/// so a later ordinary upload cannot replace the source or its recordings.
fn checked_out(conn: &Connection, scope: &str, record: &str) -> DbResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT id FROM meetings WHERE CASE WHEN json_valid(metadata_json)
         THEN json_extract(metadata_json,'$.paired_checkout') END = ?1 LIMIT 1",
            [format!("{scope}:{record}")],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn existing_checkout(db: &Database, scope: &str, record: &str) -> DbResult<Option<String>> {
    db.with_conn(|conn| checked_out(conn, scope, record))
}

/// Import the displayed content and selected media. Never adopt a
/// remote path, runtime state, AI destination, grant, ID or agent annotation.
pub fn checkout_meeting(
    db: &Database,
    scope: &str,
    record: &str,
    doc: &Value,
    staged: Option<tempfile::TempDir>,
) -> DbResult<String> {
    if scope.is_empty()
        || !ow_core::host_records::valid_record_id(record)
        || doc["kind"] != "meeting"
        || doc["session"]["id"] != record
    {
        return Err(DbError::Validation("Mismatched meeting copy.".into()));
    }
    let spool = staged
        .as_ref()
        .map(|d| d.path().to_string_lossy().into_owned());
    let id = staged
        .as_ref()
        .and_then(|d| d.path().file_name())
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("m_{}", Uuid::new_v4().simple()));
    let metadata = json!({"paired_checkout":format!("{scope}:{record}")}).to_string();
    let now = format_utc(Utc::now());
    db.with_tx(|tx| {
        if checked_out(tx, scope, record)?.is_some() {
            return Err(DbError::Validation(
                "An editable copy already exists. Refresh the reader to open it.".into(),
            ));
        }
        meeting(tx, &id, doc, &metadata, &now)?;
        tx.execute(
            "UPDATE meetings SET spool_dir=?1, agent_provider=NULL, agent_model=NULL WHERE id=?2",
            params![spool, id],
        )?;
        Ok(())
    })?;
    if let Some(dir) = staged {
        let _ = dir.keep();
    }
    Ok(id)
}

fn meeting(tx: &Transaction<'_>, id: &str, doc: &Value, meta: &str, now: &str) -> DbResult<()> {
    let m = preview_card(id, doc)?;
    let start = format_utc(m.started_at);
    let end = format_utc(m.ended_at.unwrap_or(m.started_at));
    tx.execute("INSERT INTO meetings(id,title,status,started_at,ended_at,paused_total_ms,notes,summary,asr_model,agent_provider,agent_model,metadata_json,created_at,updated_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?4,?13)",
        params![id,m.title,m.status,start,end,m.paused_total_ms,m.notes,m.summary,m.asr_model,
            m.agent_provider,m.agent_model,meta,now])?;

    let mut speakers = HashMap::new();
    for p in rows(doc, "participants") {
        let Some(key) = p["id"].as_str().filter(|v| !v.is_empty()) else {
            continue;
        };
        let name = p["display_name"].as_str().unwrap_or("Speaker");
        let uid = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO meeting_speakers(id,meeting_id,speaker_key,display_name,role,is_provisional,created_at,updated_at)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?7)",
            params![uid,id,key,name,p["kind"].as_str().unwrap_or("participant"),p["is_provisional"].as_bool().unwrap_or(false),start])?;
        speakers.insert(key, (uid, name));
    }
    let mut insert=tx.prepare("INSERT INTO meeting_segments(id,meeting_id,seq,channel,start_ms,end_ms,text,speaker_id,speaker_label,speaker_pinned,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)")?;
    // Apply the transcript corrections before assigning fresh segment IDs.
    let corrections = doc["session"]["state_json"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .map(|value| ow_core::term_corrections::TranscriptCorrections::from_state(&value))
        .unwrap_or_default();
    for (n, seg) in rows(doc, "segments").enumerate() {
        let speaker = seg["speaker_participant_id"]
            .as_str()
            .and_then(|k| speakers.get(k));
        let from = millis(&seg["start_s"]);
        let mut text = seg["text"].as_str().unwrap_or_default().to_owned();
        corrections.project(seg["id"].as_str().unwrap_or_default(), &mut text);
        insert.execute(params![
            Uuid::new_v4().to_string(),
            id,
            n as i64,
            seg["channel"].as_str().unwrap_or("mixed"),
            from,
            millis(&seg["end_s"]).max(from),
            text,
            speaker.map(|(uid, _)| uid),
            speaker
                .map(|(_, name)| *name)
                .or_else(|| seg["speaker_label"].as_str()),
            seg["speaker_pinned"].as_bool().unwrap_or(false),
            start
        ])?;
    }
    for item in rows(doc, "state_items") {
        let Some(body) = item["text"].as_str().filter(|v| !v.trim().is_empty()) else {
            continue;
        };
        let kind = item["card"].as_str().unwrap_or("note");
        tx.execute("INSERT INTO meeting_insights(id,meeting_id,kind,title,content,status,created_at,updated_at)
                VALUES(?1,?2,?3,'',?4,?5,?6,?6)",
            params![Uuid::new_v4().to_string(),id,kind,body,item["status"].as_str().unwrap_or("active"),end])?;
    }
    for item in rows(doc, "questions") {
        if let Some(q) = item["text"].as_str() {
            tx.execute("INSERT INTO meeting_questions(id,meeting_id,question,status,answer_text,asked_at,resolved_at)
                    VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![Uuid::new_v4().to_string(),id,q,item["status"].as_str().unwrap_or("open"),item["answer_text"].as_str(),
                    item["asked_at"].as_str().unwrap_or(&start),item["resolved_at"].as_str()])?;
        }
    }
    Ok(())
}
