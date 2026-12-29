//! Convert Python host rows before the normal legacy migrations would make
//! them local records. Only the private, disposable staging copy is writable.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use base64::{Engine, engine::general_purpose::STANDARD};
use ow_core::host_records::{
    HostedFile, HostedKey, HostedKind, is_ordinary_segment, valid_record_id,
};
use rusqlite::{Connection, Row, types::ValueRef};
use serde_json::{Value, json};

use crate::backup::{
    BackupError, BackupNames, BackupResult, MAX_FILES, check_cancel, file_sha256_and_size,
    has_table, safe_member, safe_path, table_columns,
};

fn invalid() -> BackupError {
    BackupError::Message("Invalid or shared media path in a paired Python record.".into())
}

// Mirror services/remote_records/kinds.py. Never serialize whole SQLite rows.
// Application names, local paths, host tokens and provider settings stay off the wire.
const ENTRY: &str = "id text raw_text timestamp model transcription_time audio_duration file_size
                     cleanup_provider cleanup_model source_name title";
const EXT: &str = "entry_kind cleanup_level cleaned_text language";
const SESSION: &str = "id title status started_at ended_at paused_total_s cloud_enabled
                       asr_model agent_provider agent_model state_json state_seq";
const CHILDREN: &[(&str, &str, &str)] = &[
    (
        "segments",
        "meeting_segments",
        "id meeting_id chunk_id channel start_s end_s text
        speaker_participant_id speaker_source speaker_pinned embedding created_at",
    ),
    (
        "chunks",
        "meeting_audio_chunks",
        "id meeting_id channel seq file_path start_s duration_s
        sample_rate asr_status asr_attempts asr_error",
    ),
    (
        "participants",
        "meeting_participants",
        "id meeting_id display_name kind name_source
        is_provisional created_at updated_at",
    ),
    (
        "state_items",
        "meeting_state_items",
        "id meeting_id card text data_json status
        author_type author_id pinned revision evidence_json created_at updated_at",
    ),
    (
        "questions",
        "meeting_questions",
        "id meeting_id text status answer_text answer_source
        answer_confidence suggested_answer_text suggested_confidence thread_json evidence_json
        asked_at resolved_at resolved_by",
    ),
    (
        "events",
        "meeting_events",
        "id meeting_id seq ts actor_type actor_id action target_id
        payload_json inverse_json",
    ),
];

fn fields(row: &Row<'_>, names: &str) -> BackupResult<Value> {
    let mut out = json!({});
    for name in names.split_ascii_whitespace() {
        let Ok(index) = row.as_ref().column_index(name) else {
            continue;
        };
        out[name] = match row.get_ref(index)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n)
                if matches!(
                    name,
                    "cloud_enabled" | "is_provisional" | "speaker_pinned" | "pinned"
                ) =>
            {
                json!(n != 0)
            }
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(n) => json!(n),
            ValueRef::Text(_) => json!(row.get::<_, String>(index)?),
            ValueRef::Blob(bytes) if name == "embedding" => json!({"$b64": STANDARD.encode(bytes)}),
            ValueRef::Blob(_) => {
                return Err(BackupError::Message(
                    "Unexpected binary record field.".into(),
                ));
            }
        };
    }
    Ok(out)
}

fn session_artifact(name: &str) -> bool {
    name.ends_with("_session.wav")
        || name.ends_with("_session.json")
        || ow_core::meeting_screenshots::MeetingScreenshot::parse(name).is_some()
}

struct Stage<'a> {
    root: &'a Path,
    data: &'a Path,
    names: &'a BackupNames,
    files: &'a mut Vec<Value>,
    // Index only original members. A file can be moved into one bundle, once.
    original: BTreeMap<String, usize>,
    cancel: Option<&'a Arc<AtomicBool>>,
}

impl Stage<'_> {
    fn path(&self, relative: &str) -> BackupResult<PathBuf> {
        safe_path(self.data, relative, self.names)
    }

    fn write_json(&mut self, rel: &str, value: &Value) -> BackupResult<PathBuf> {
        if self.files.len() >= MAX_FILES {
            return Err(BackupError::Message(
                "Too many files after paired record conversion.".into(),
            ));
        }
        let path = self.path(rel)?;
        let mut file = BufWriter::new(fs::File::create_new(&path)?);
        serde_json::to_writer(&mut file, value)?;
        file.flush()?;
        drop(file);
        let (sha, size) = file_sha256_and_size(&path)?;
        self.files
            .push(json!({"path":format!("data/{rel}"),"sha256":sha,"size":size}));
        Ok(path)
    }

    fn begin(&mut self, key: &HostedKey, name: &str) -> BackupResult<String> {
        let group = match key.kind {
            HostedKind::Dictation => "recordings",
            HostedKind::Meeting => "meetings",
        };
        let base = format!("{group}/devices/{}", key.owner);
        fs::create_dir_all(self.path(&base)?)?;
        let marker = format!("{base}/owner.json");
        let path = self.path(&marker)?;
        if path.try_exists()? {
            if !path.is_file()
                || path.metadata()?.len() >= 4096
                || serde_json::from_slice::<Value>(&fs::read(path)?)?["id"] != key.owner
            {
                return Err(invalid());
            }
        } else {
            self.write_json(&marker, &json!({"id":key.owner,"name":name}))?;
        }
        let dest = format!("{base}/{}", key.record);
        // Never merge untrusted legacy files into a client-visible folder.
        fs::create_dir(self.path(&dest)?)?;
        Ok(dest)
    }

    fn move_file(&mut self, from: &str, dest: &str, member: &str) -> BackupResult<u64> {
        check_cancel(self.cancel)?;
        let idx = self.original.remove(from).ok_or_else(invalid)?;
        let rel = format!("{dest}/{member}");
        let path = self.path(&rel)?;
        if path.try_exists()? {
            return Err(invalid());
        }
        fs::create_dir_all(self.path(&format!("{dest}/audio"))?)?;
        // Rename the staged link itself. Never edit the contents of linked media.
        fs::rename(self.path(from)?, path)?;
        self.files[idx]["path"] = json!(format!("data/{rel}"));
        self.files[idx]["size"].as_u64().ok_or_else(invalid)
    }

    fn relative(&self, path: &str) -> BackupResult<String> {
        // rebase_database already resolved these paths under the *future* root.
        // Don't resolve symlinks or read anything from that live profile here.
        let rel = Path::new(path)
            .strip_prefix(self.root)
            .map_err(|_| invalid())?;
        let text = rel.to_str().ok_or_else(invalid)?.replace('\\', "/");
        safe_member(&format!("data/{text}"), self.names)?;
        Ok(text)
    }

    fn recording_path(&self, audio: &str) -> BackupResult<String> {
        if Path::new(audio).is_absolute() {
            self.relative(audio)
        } else {
            Ok(format!(
                "recordings/{}",
                audio.strip_prefix("recordings/").unwrap_or(audio)
            ))
        }
    }

    fn check_recordings(&self, db: &Connection) -> BackupResult<()> {
        // A local copy must not lose its recording to a paired row, including
        // when one row uses a relative name and the other an absolute path.
        let mut seen = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT audio_file,origin_device_id IS NOT NULL FROM transcription_history
            WHERE audio_file IS NOT NULL AND audio_file!=''",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            check_cancel(self.cancel)?;
            let rel = self
                .recording_path(&row.get::<_, String>(0)?)?
                .to_lowercase();
            if rel.starts_with("recordings/devices/") {
                let paired = row.get::<_, bool>(1)?;
                if let Some(previous) = seen.insert(rel, paired)
                    && (paired || previous)
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    fn dictation(&mut self, row: &Row<'_>, key: &HostedKey, dest: &str) -> BackupResult<Value> {
        let mut doc = json!({"entry":fields(row,ENTRY)?,"entry_ext":fields(row,EXT)?,"audio":null});
        if row.as_ref().column_index("audio_file").is_err() {
            return Ok(doc);
        }
        if let Some(audio) = row
            .get::<_, Option<String>>("audio_file")?
            .filter(|s| !s.is_empty())
        {
            let rel = self.recording_path(&audio)?;
            let base = format!("recordings/devices/{}/", key.owner);
            let name = rel
                .strip_prefix(&base)
                .filter(|s| !s.contains(['/', '\\']) && s.to_ascii_lowercase().ends_with(".wav"))
                .ok_or_else(invalid)?;
            let name = if is_ordinary_segment(name) {
                name
            } else {
                "recording.wav"
            };
            let member = format!("audio/{name}");
            self.move_file(&rel, dest, &member)?;
            doc["audio"] = json!(member);
        }
        Ok(doc)
    }

    fn meeting(
        &mut self,
        db: &Connection,
        row: &Row<'_>,
        key: &HostedKey,
        dest: &str,
    ) -> BackupResult<Value> {
        let spool = self.relative(&row.get::<_, String>("spool_dir")?)?;
        let prefix = format!("{spool}/");
        let mut names = BTreeSet::new();
        let mut doc = json!({"session":fields(row,SESSION)?,"files":{},"update":false});
        for &(part, table, cols) in CHILDREN {
            let mut children = Vec::new();
            if has_table(db, table)? {
                let order = if part == "segments" {
                    "start_s,rowid"
                } else {
                    "rowid"
                };
                let mut stmt = db.prepare_cached(&format!(
                    "SELECT * FROM {table} WHERE meeting_id=?1 ORDER BY {order}"
                ))?;
                let mut rows = stmt.query([&key.record])?;
                while let Some(child) = rows.next()? {
                    check_cancel(self.cancel)?;
                    let mut item = fields(child, cols)?;
                    if part == "chunks" {
                        let rel = self.relative(item["file_path"].as_str().ok_or_else(invalid)?)?;
                        let name = rel
                            .strip_prefix(&prefix)
                            .filter(|n| is_ordinary_segment(n))
                            .ok_or_else(invalid)?;
                        if matches!(name, "playback.wav" | "playback.json")
                            || [".pcm", ".recovery.json", ".orphan", ".tmp"]
                                .iter()
                                .any(|s| name.ends_with(s))
                        {
                            return Err(invalid());
                        }
                        names.insert(name.to_owned());
                        item["file_path"] = json!(name);
                    }
                    children.push(item);
                }
            }
            doc[part] = Value::Array(children);
        }
        // Python keeps compact recordings alongside chunks, without SQL rows.
        // Only include session media and screenshot names Python would export.
        for (path, _) in self
            .original
            .range(prefix.clone()..)
            .take_while(|(s, _)| s.starts_with(&prefix))
        {
            let name = &path[prefix.len()..];
            if is_ordinary_segment(name) && session_artifact(name) {
                names.insert(name.into());
            }
        }
        for name in names {
            let member = format!("audio/{name}");
            let size = self.move_file(&format!("{prefix}{name}"), dest, &member)?;
            doc["files"][member] = json!(size);
        }
        Ok(doc)
    }

    fn check_spools(&self, db: &Connection) -> BackupResult<()> {
        // Compact audio has no explicit foreign key. Refuse ambiguous ownership
        // even if only one of the records pointing here came from a client.
        let mut owners = BTreeMap::new();
        let mut stmt = db.prepare("SELECT id,spool_dir,origin_device_id FROM meeting_sessions")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            check_cancel(self.cancel)?;
            let Some(owner) = row.get::<_, Option<String>>(2)? else {
                continue;
            };
            let rel = self.relative(&row.get::<_, String>(1)?)?;
            let parts: Vec<_> = rel.split('/').collect();
            let valid = match parts.as_slice() {
                ["meetings", name] => {
                    !name.eq_ignore_ascii_case("devices") && is_ordinary_segment(name)
                }
                ["meetings", "devices", device, name] => {
                    *device == owner && is_ordinary_segment(name)
                }
                _ => false,
            };
            if !valid
                || owners
                    .insert(rel.to_lowercase(), row.get::<_, String>(0)?)
                    .is_some()
            {
                return Err(invalid());
            }
        }
        if owners.is_empty() {
            return Ok(());
        }
        for (table, sql) in [
            (
                "meeting_sessions",
                "SELECT id,spool_dir FROM meeting_sessions",
            ),
            (
                "meeting_audio_chunks",
                "SELECT meeting_id,file_path FROM meeting_audio_chunks",
            ),
        ] {
            if !has_table(db, table)? {
                continue;
            }
            let mut stmt = db.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                check_cancel(self.cancel)?;
                let rel = self.relative(&row.get::<_, String>(1)?)?.to_lowercase();
                let mut parent = rel.as_str();
                loop {
                    if let Some(owner) = owners.get(parent)
                        && owner != &row.get::<_, String>(0)?
                    {
                        return Err(invalid());
                    }
                    let Some((next, _)) = parent.rsplit_once('/') else {
                        break;
                    };
                    parent = next;
                }
            }
        }
        Ok(())
    }

    fn records(
        &mut self,
        db: &Connection,
        files: &mut Vec<HostedFile>,
        kind: HostedKind,
    ) -> BackupResult<()> {
        let table = match kind {
            HostedKind::Dictation => "transcription_history",
            HostedKind::Meeting => "meeting_sessions",
        };
        let columns = table_columns(db, table)?;
        if !columns.contains("origin_device_id") {
            return Ok(());
        }
        let start = files.len();
        let mut stmt = db.prepare(&format!(
            "SELECT * FROM {table} WHERE origin_device_id IS NOT NULL"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            check_cancel(self.cancel)?;
            if files.len() == start {
                match kind {
                    HostedKind::Meeting => self.check_spools(db)?,
                    HostedKind::Dictation if columns.contains("audio_file") => {
                        self.check_recordings(db)?
                    }
                    _ => {}
                }
            }
            let key = HostedKey {
                kind,
                owner: row.get("origin_device_id")?,
                record: row.get("id")?,
            };
            if !valid_record_id(&key.owner) || !valid_record_id(&key.record) {
                return Err(BackupError::Message(
                    "Invalid paired record or computer ID.".into(),
                ));
            }
            let name = if columns.contains("origin_device_name") {
                row.get::<_, Option<String>>("origin_device_name")?
            } else {
                None
            };
            let name = name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .unwrap_or("Former computer");
            let dest = self.begin(&key, name)?;
            let mut doc = match kind {
                HostedKind::Dictation => self.dictation(row, &key, &dest)?,
                HostedKind::Meeting => self.meeting(db, row, &key, &dest)?,
            };
            doc["format"] = json!(1);
            doc["kind"] = json!(kind.name());
            doc["id"] = json!(key.record);
            doc["origin_device_id"] = json!(key.owner);
            doc["origin_device_name"] = json!(name);
            let manifest = self.write_json(&format!("{dest}/record.json"), &doc)?;
            files.push(HostedFile { key, manifest });
        }
        if files.len() == start {
            return Ok(());
        }
        // Remove the originals only from the private copy. Otherwise migration
        // creates second, local, exportable copies. Some old schemas lack CASCADE.
        if kind == HostedKind::Meeting {
            for child in ["meeting_segment_delivery", "meeting_agent_delivery_cursors"]
                .into_iter()
                .chain(CHILDREN.iter().map(|c| c.1))
            {
                if has_table(db, child)? {
                    db.execute(
                        &format!(
                            "DELETE FROM {child} WHERE meeting_id IN
                        (SELECT id FROM meeting_sessions WHERE origin_device_id IS NOT NULL)"
                        ),
                        [],
                    )?;
                }
            }
        }
        db.execute(
            &format!("DELETE FROM {table} WHERE origin_device_id IS NOT NULL"),
            [],
        )?;
        Ok(())
    }
}

pub(crate) fn convert(
    conn: &mut Connection,
    root: &Path,
    data: &Path,
    names: &BackupNames,
    manifest: &mut Value,
    cancel: Option<&Arc<AtomicBool>>,
) -> BackupResult<Vec<HostedFile>> {
    let files = manifest["files"].as_array_mut().ok_or_else(invalid)?;
    let original = files
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let path = m["path"].as_str()?.strip_prefix("data/")?;
            Some((path.to_string(), i))
        })
        .collect();
    let mut stage = Stage {
        root,
        data,
        names,
        files,
        original,
        cancel,
    };
    let mut result = Vec::new();
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let tx = conn.transaction()?;
    for kind in [HostedKind::Dictation, HostedKind::Meeting] {
        stage.records(&tx, &mut result, kind)?;
    }
    tx.commit()?;
    Ok(result)
}
