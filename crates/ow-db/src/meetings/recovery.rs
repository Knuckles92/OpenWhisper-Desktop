//! Inventory retained by the one-way Python profile migration.
use super::{
    DbError, DbResult, Meeting, MeetingsRepository, NewMeetingSegment, format_utc, insert_segments,
};
use chrono::{DateTime, Utc};
use rusqlite::params;
use std::path::PathBuf;

#[derive(Debug)]
pub struct PythonChunk {
    pub id: i64,
    pub seq: u32,
    pub channel: String,
    pub file_path: PathBuf,
    pub start_s: f64,
    pub committed: bool,
}

fn has_python_spools(conn: &rusqlite::Connection) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT count(*)=2 FROM pragma_table_info('meeting_sessions')
         WHERE name IN ('id','spool_dir')",
        [],
        |row| row.get(0),
    )?)
}

/// Backup checks all retained Python chunk paths. Discarding the imported
/// copy must retire those references in the same transaction.
pub(super) fn delete_python_capture(tx: &rusqlite::Transaction<'_>, id: &str) -> DbResult<()> {
    if !has_python_spools(tx)? {
        return Ok(());
    }
    let imported: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM meeting_sessions s JOIN meetings m
         ON m.id=s.id AND m.spool_dir=s.spool_dir WHERE m.id=?1)",
        [id],
        |row| row.get(0),
    )?;
    if imported {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('meeting_audio_chunks') WHERE name='meeting_id')",
            [], |row| row.get::<_,bool>(0),
        )? {
            tx.execute("DELETE FROM meeting_audio_chunks WHERE meeting_id=?1", [id])?;
        }
        tx.execute("DELETE FROM meeting_sessions WHERE id=?1", [id])?;
    }
    Ok(())
}

impl MeetingsRepository {
    /// Keep the existing turns intact. A failed final save must not leave new
    /// partial turns behind for a later attempt to transcribe a second time.
    pub fn finish_python_recovery(
        &self,
        original: &Meeting,
        status: &str,
        ended_at: DateTime<Utc>,
        state_json: &str,
        segments: Vec<NewMeetingSegment>,
    ) -> DbResult<()> {
        if !matches!(status, "ended" | "failed")
            || segments.iter().any(|s| s.meeting_id != original.id)
        {
            return Err(DbError::Validation("Invalid meeting recovery.".into()));
        }
        self.db.with_tx(|tx| {
            insert_segments(tx, segments)?;
            let changed = tx.execute(
                "UPDATE meetings SET status=?1,ended_at=?2,state_json=?3,updated_at=?4
                 WHERE id=?5 AND status=?6 AND state_json IS ?7 AND spool_dir=?8",
                params![
                    status,
                    format_utc(ended_at),
                    state_json,
                    format_utc(Utc::now()),
                    original.id,
                    original.status,
                    original.state_json,
                    original.spool_dir
                ],
            )?;
            if changed != 1 {
                return Err(DbError::Validation(
                    "The meeting changed during recovery. Try again.".into(),
                ));
            }
            Ok(())
        })
    }

    /// Only match imported sessions still owned locally. The caller checks
    /// every folder against the configured root before touching any files.
    pub fn python_spools(&self) -> DbResult<Vec<(String, PathBuf, bool)>> {
        self.db.with_conn(|conn| {
            if !has_python_spools(conn)? {
                return Ok(Vec::new());
            }
            let mut sql = String::from(
                "SELECT m.id,m.spool_dir,m.status IN ('needs_recovery','ending')
                FROM meetings m INNER JOIN meeting_sessions legacy ON legacy.id=m.id
                WHERE m.spool_dir=legacy.spool_dir AND m.status NOT IN ('active','paused')
                AND NOT coalesce(json_extract(CASE WHEN json_valid(m.state_json)
                    THEN m.state_json END,'$.finalization.card_deferred'),0)",
            );
            let mut params = Vec::new();
            if let Some(local) =
                crate::OriginFilter::LocalOnly.predicate(conn, "meetings", "m", &mut params)?
            {
                sql.push_str(" AND ");
                sql.push_str(&local);
            }
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
                Ok((
                    row.get(0)?,
                    PathBuf::from(row.get::<_, String>(1)?),
                    row.get(2)?,
                ))
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// The chunk identity and time come from the registration. Duration is
    /// measured on the actual file, as it is for an orphan WAV sidecar.
    pub fn python_chunks(&self, id: &str) -> DbResult<Vec<PythonChunk>> {
        self.db.with_conn(|conn| {
            let available: bool = conn.query_row(
                "SELECT count(*)=7 FROM pragma_table_info('meeting_audio_chunks')
                 WHERE name IN ('id','meeting_id','seq','channel','file_path','start_s','asr_status')",
                [],
                |r| r.get(0),
            )?;
            if !available {
                return Ok(Vec::new());
            }
            let mut query = conn.prepare(
                "SELECT id,seq,channel,file_path,start_s,asr_status='done'
                 FROM meeting_audio_chunks WHERE meeting_id=?1 ORDER BY channel,seq",
            )?;
            let rows = query.query_map([id], |row| {
                Ok(PythonChunk {
                    id: row.get(0)?,
                    seq: row.get(1)?,
                    channel: row.get(2)?,
                    file_path: PathBuf::from(row.get::<_, String>(3)?),
                    start_s: row.get(4)?,
                    committed: row.get(5)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Database, MeetingsRepository, NewMeeting};

    #[test]
    fn python_meeting_recovery_skips_profiles_without_capture_columns() {
        let db = Database::in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute_batch(
                "CREATE TABLE meeting_sessions(id TEXT PRIMARY KEY, status TEXT);
                 CREATE TABLE meeting_audio_chunks(id INTEGER PRIMARY KEY);",
            )?;
            Ok(())
        })
        .unwrap();
        let repo = MeetingsRepository::new(db);
        let meeting = repo
            .create(NewMeeting {
                title: "Saved".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(repo.python_spools().unwrap().is_empty());
        assert!(repo.python_chunks(&meeting.id).unwrap().is_empty());
        assert!(repo.delete(&meeting.id).unwrap());
    }
}
