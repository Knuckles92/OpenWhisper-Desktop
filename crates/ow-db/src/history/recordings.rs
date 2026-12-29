//! Operations on saved local recordings. The retry queue is independent of the
//! most recent history page. Kept recordings remain eligible for manual retry.

use super::{HistoryEntry, HistoryRepository, SELECT_HISTORY_COLUMNS, row_to_history_entry};
use crate::{DbError, DbResult, OriginFilter};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HistoryClearResult {
    pub entries: usize,
    pub recordings: usize,
    pub failures: usize,
}

fn has_python_flag(conn: &Connection) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('transcription_history') WHERE name='retry_kept')",
        [],
        |row| row.get(0),
    )?)
}

fn local_only(conn: &Connection) -> DbResult<String> {
    Ok(OriginFilter::LocalOnly
        .predicate(conn, "transcription_history", "h", &mut Vec::new())?
        .expect("LocalOnly has a predicate"))
}

fn pending_retry(conn: &Connection) -> DbResult<String> {
    let python = if has_python_flag(conn)? {
        "AND h.retry_kept IS NULL"
    } else {
        ""
    };
    let local = local_only(conn)?;
    Ok(format!(
        "h.source='failed_recording' AND {local} {python}
        AND CASE WHEN json_valid(h.metadata_json)
            THEN json_extract(h.metadata_json, '$.retry_kept') END IS NULL"
    ))
}

impl HistoryRepository {
    /// The Python compatibility table may still have its original retry_kept column.
    pub fn retry_queue(&self) -> DbResult<Vec<HistoryEntry>> {
        self.db.with_conn(|conn| {
            let pending = pending_retry(conn)?;
            let mut stmt = conn.prepare(&format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h
                 WHERE {pending}
                 ORDER BY h.created_at DESC, h.id"
            ))?;
            let rows = stmt.query_map([], row_to_history_entry)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Retry All takes a snapshot of IDs. Check the current flag and origin
    /// immediately before decoding each one in case the user chose Keep.
    pub fn queued_recording(&self, id: &str) -> DbResult<Option<HistoryEntry>> {
        self.db.with_conn(|conn| {
            let pending = pending_retry(conn)?;
            let sql = format!(
                "SELECT {SELECT_HISTORY_COLUMNS} FROM transcription_history h
                WHERE h.id=?1 AND {pending}"
            );
            Ok(conn
                .query_row(&sql, [id], row_to_history_entry)
                .optional()?)
        })
    }

    pub fn keep_failed_recording(&self, id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let local = local_only(conn)?;
            let flag = if has_python_flag(conn)? {
                "retry_kept=1"
            } else {
                "metadata_json=json_set(coalesce(metadata_json, '{}'), '$.retry_kept', 1)"
            };
            Ok(conn.execute(
                &format!(
                    "UPDATE transcription_history AS h SET {flag}
                 WHERE h.id=?1 AND h.source='failed_recording' AND {local}"
                ),
                [id],
            )? == 1)
        })
    }

    /// A retry may have completed while a discard prompt was open.
    pub fn discard_failed_recording(&self, id: &str) -> DbResult<bool> {
        self.db.with_tx(|tx| {
            let local = local_only(tx)?;
            let deleted = tx.execute(
                &format!("DELETE FROM transcription_history AS h WHERE h.id=?1 AND h.source='failed_recording' AND {local}"),
                [id],
            )?;
            if deleted == 0 { return Ok(false); }
            tx.execute("DELETE FROM record_annotations WHERE record_kind='transcription' AND record_id=?1", [id])?;
            Ok(true)
        })
    }

    /// Delete only recognized recording names in the selected recordings folder.
    /// User media, links and files referenced by another device are outside this operation.
    pub fn clear_local_history(&self, recordings: Option<&Path>) -> DbResult<HistoryClearResult> {
        let mut files = Vec::new();
        if let Some(root) = recordings {
            match root.read_dir() {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry?;
                        let path = entry.path();
                        if entry.file_type()?.is_file() && recording_name(&path) {
                            files.push(path);
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        let mut result = HistoryClearResult {
            entries: self.clear_all()?,
            ..Default::default()
        };
        if let Some(root) = recordings {
            for path in files {
                match self.remove_unreferenced_recording(root, &path) {
                    Err(_) => result.failures += 1,
                    Ok(()) if !path.exists() => result.recordings += 1,
                    Ok(()) => {}
                }
            }
        }
        Ok(result)
    }
}

fn recording_name(path: &Path) -> bool {
    let Some(stem) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("recording_"))
        .and_then(|n| n.strip_suffix(".wav"))
    else {
        return false;
    };
    if let Some(job) = stem.strip_prefix("dict-") {
        return uuid::Uuid::parse_str(job).is_ok();
    }
    let (stamp, suffix) = stem.split_once('-').unwrap_or((stem, ""));
    chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d_%H%M%S").is_ok()
        && (suffix.is_empty() || suffix.parse::<u32>().is_ok() || suffix.starts_with("recovered-"))
}

pub(super) fn finish_retry(tx: &Transaction<'_>, entry: &mut HistoryEntry) -> DbResult<()> {
    if !entry.is_local() {
        return Err(DbError::Validation(
            "Only local recordings can be retried.".into(),
        ));
    }
    if let Some(meta) = &entry.metadata_json {
        let mut metadata: serde_json::Value = serde_json::from_str(meta)?;
        if let Some(object) = metadata.as_object_mut() {
            object.remove("retry_kept");
            object.remove("failed");
            entry.metadata_json = Some(metadata.to_string());
        }
    }
    entry.tags.retain(|tag| tag != "failed_recording");
    if has_python_flag(tx)? {
        tx.execute(
            "UPDATE transcription_history SET retry_kept=NULL WHERE id=?1",
            [&entry.id],
        )?;
    }
    Ok(())
}
