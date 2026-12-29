//! Short reference numbers: `R-001` for dictations, `U-001` for uploads, `M-001` for meetings and
//! `W-001` for walkthroughs.
//!
//! Numbers live in `record_refs`, filled by insert triggers. Deleting a record leaves its number
//! taken, so a reference never comes to mean something else.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::connection::Database;
use crate::error::DbResult;

/// What a reference points to, as `record_annotations` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum RecordKind {
    Transcription,
    Meeting,
    Walkthrough,
}

impl RecordKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Transcription => "transcription",
            Self::Meeting => "meeting",
            Self::Walkthrough => "walkthrough",
        }
    }
}

pub(crate) const MIGRATION: &str = r#"
CREATE TABLE IF NOT EXISTS record_refs (
    record_kind TEXT NOT NULL,
    record_id TEXT NOT NULL,
    prefix TEXT NOT NULL,
    number INTEGER NOT NULL,
    PRIMARY KEY (record_kind, record_id),
    UNIQUE (prefix, number)
);

CREATE TRIGGER IF NOT EXISTS transcription_history_ref
AFTER INSERT ON transcription_history
WHEN CASE WHEN json_valid(new.metadata_json) THEN nullif(json_extract(new.metadata_json, '$.origin_device_id'), '') END IS NULL
BEGIN
    INSERT OR IGNORE INTO record_refs (record_kind, record_id, prefix, number)
    SELECT 'transcription', new.id, p.prefix,
           (SELECT COALESCE(MAX(number), 0) + 1 FROM record_refs WHERE prefix = p.prefix)
    FROM (SELECT CASE new.source WHEN 'upload' THEN 'U' ELSE 'R' END AS prefix) AS p;
END;

CREATE TRIGGER IF NOT EXISTS meetings_ref
AFTER INSERT ON meetings
WHEN CASE WHEN json_valid(new.metadata_json) THEN nullif(json_extract(new.metadata_json, '$.origin_device_id'), '') END IS NULL
BEGIN
    INSERT OR IGNORE INTO record_refs (record_kind, record_id, prefix, number)
    VALUES ('meeting', new.id, 'M',
            (SELECT COALESCE(MAX(number), 0) + 1 FROM record_refs WHERE prefix = 'M'));
END;
"#;

// A guide and its transcription share W-001. Each can be resolved and
// deleted independently. Preserve reserved numbers for deleted records.
pub(crate) const SHARED_WALKTHROUGH_REFS: &str = r#"
DROP TRIGGER IF EXISTS transcription_history_ref;
DROP TRIGGER IF EXISTS meetings_ref;
CREATE TABLE record_refs_v9 (
    record_kind TEXT NOT NULL,
    record_id TEXT NOT NULL,
    prefix TEXT NOT NULL,
    number INTEGER NOT NULL,
    PRIMARY KEY (record_kind, record_id),
    UNIQUE (record_kind, prefix, number)
);
INSERT INTO record_refs_v9 SELECT record_kind, record_id, prefix, number FROM record_refs;
DROP TABLE record_refs;
ALTER TABLE record_refs_v9 RENAME TO record_refs;
"#;

pub(crate) fn import_walkthrough_numbers(conn: &Connection) -> DbResult<()> {
    let present: bool = conn.query_row(
        "SELECT COUNT(*)=2 FROM pragma_table_info('transcription_history')
         WHERE name IN ('ref_prefix', 'record_number')",
        [],
        |r| r.get(0),
    )?;
    if present {
        conn.execute(
            "UPDATE OR IGNORE record_refs AS r SET prefix='W', number=h.record_number
             FROM transcription_history h WHERE r.record_kind='transcription'
             AND r.record_id=h.id AND h.ref_prefix='W' AND h.record_number >= 1",
            [],
        )?;
    }
    Ok(())
}

/// Number the records that were saved before references existed, oldest first. Numbers the Python
/// app already gave are kept.
pub(crate) fn backfill(conn: &Connection) -> DbResult<()> {
    let has = |table: &str, column: &str| -> DbResult<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |row| row.get(0),
        )?)
    };
    if has("transcription_history", "record_number")? && has("transcription_history", "ref_prefix")?
    {
        conn.execute(
            "INSERT OR IGNORE INTO record_refs
             SELECT 'transcription', id, ref_prefix, record_number FROM transcription_history
             WHERE ref_prefix IN ('R', 'U') AND record_number >= 1 ORDER BY created_at, id",
            [],
        )?;
    }
    if has("meeting_sessions", "meeting_number")? {
        conn.execute(
            "INSERT OR IGNORE INTO record_refs
             SELECT 'meeting', s.id, 'M', s.meeting_number FROM meeting_sessions s
             JOIN meetings m ON m.id = s.id WHERE s.meeting_number >= 1",
            [],
        )?;
    }
    for (kind, prefix, rows) in [
        (
            "transcription",
            "U",
            "SELECT id, created_at AS at, metadata_json FROM transcription_history WHERE source = 'upload'",
        ),
        (
            "transcription",
            "R",
            "SELECT id, created_at AS at, metadata_json FROM transcription_history WHERE source <> 'upload'",
        ),
        (
            "meeting",
            "M",
            "SELECT id, started_at AS at, metadata_json FROM meetings",
        ),
    ] {
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO record_refs
                 SELECT ?1, r.id, ?2,
                        (SELECT COALESCE(MAX(number), 0) FROM record_refs WHERE prefix = ?2)
                        + ROW_NUMBER() OVER (ORDER BY r.at, r.id)
                 FROM ({rows}) AS r
                 WHERE CASE WHEN json_valid(r.metadata_json) THEN nullif(json_extract(r.metadata_json, '$.origin_device_id'), '') END IS NULL
                   AND NOT EXISTS (SELECT 1 FROM record_refs
                                   WHERE record_kind = ?1 AND record_id = r.id)"
            ),
            [kind, prefix],
        )?;
    }
    Ok(())
}

fn format_ref(prefix: &str, number: i64) -> String {
    format!("{prefix}-{number:03}")
}

/// History has three numbering sequences. A bare number cannot choose one.
pub(crate) fn transcription_reference(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    let text = text.strip_prefix('#').unwrap_or(&text);
    let (name, digits) = text.split_at(text.find(|c: char| !c.is_ascii_alphabetic())?);
    let prefix = match name {
        "r" | "rec" | "record" | "dict" | "dictation" => "R",
        "u" | "upload" | "file" => "U",
        "w" | "wt" | "walkthrough" => "W",
        _ => return None,
    };
    let digits = digits
        .strip_prefix(|c: char| matches!(c, '-' | '_' | '#') || c.is_whitespace())
        .unwrap_or(digits)
        .trim_start_matches('0');
    if digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format_ref(prefix, digits.parse().ok()?))
}

/// Reads and resolves references.
#[derive(Debug, Clone)]
pub struct RefRepository {
    db: Database,
}

impl RefRepository {
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn get(&self, kind: RecordKind, id: &str) -> DbResult<Option<String>> {
        self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT prefix, number FROM record_refs WHERE record_kind = ?1 AND record_id = ?2",
                    [kind.name(), id],
                    |row| Ok(format_ref(&row.get::<_, String>(0)?, row.get(1)?)),
                )
                .optional()?)
        })
    }

    /// Every reference of one kind, by record ID.
    pub fn all(&self, kind: RecordKind) -> DbResult<HashMap<String, String>> {
        self.db.with_conn(|conn| {
            let mut query = conn.prepare(
                "SELECT record_id, prefix, number FROM record_refs WHERE record_kind = ?1",
            )?;
            let rows = query.query_map([kind.name()], |row| {
                Ok((
                    row.get(0)?,
                    format_ref(&row.get::<_, String>(1)?, row.get(2)?),
                ))
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Number a walkthrough, which has no table of its own. Keeps a number it already has.
    pub fn assign_walkthrough(&self, id: &str) -> DbResult<()> {
        self.db.with_tx(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO record_refs VALUES ('walkthrough', ?1, 'W',
                 (SELECT COALESCE(MAX(number), 0) + 1 FROM record_refs WHERE prefix = 'W'))",
                [id],
            )?;
            Ok(())
        })
    }

    /// The record ID behind `R-001`, `latest` or an ID. Meetings and walkthroughs also accept
    /// `#001` and `1`; dictations and uploads are numbered apart, so a bare number is ambiguous.
    /// The result may name a record that has since been deleted.
    pub fn resolve(&self, kind: RecordKind, text: &str) -> DbResult<Option<String>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        if text.eq_ignore_ascii_case("latest") {
            return self.latest(kind);
        }
        let numbered = match text.split_once('-') {
            Some((prefix, digits)) => Some((prefix.to_ascii_uppercase(), digits))
                .filter(|(p, _)| ["R", "U", "M", "W"].contains(&p.as_str())),
            None => match kind {
                RecordKind::Transcription => None,
                RecordKind::Meeting => Some(("M".to_owned(), text.trim_start_matches('#'))),
                RecordKind::Walkthrough => Some(("W".to_owned(), text.trim_start_matches('#'))),
            },
        };
        let numbered = numbered.and_then(|(prefix, digits)| {
            let number: i64 = digits.parse().ok().filter(|n| *n > 0)?;
            digits
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then_some((prefix, number))
        });
        let Some((prefix, number)) = numbered else {
            return Ok(Some(text.to_owned()));
        };
        let found = self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT record_id FROM record_refs
                     WHERE record_kind = ?1 AND prefix = ?2 AND number = ?3",
                    params![kind.name(), prefix, number],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })?;
        Ok(found)
    }

    fn latest(&self, kind: RecordKind) -> DbResult<Option<String>> {
        let query = match kind {
            RecordKind::Transcription => {
                "SELECT id FROM transcription_history WHERE CASE WHEN json_valid(metadata_json) THEN nullif(json_extract(metadata_json, '$.origin_device_id'), '') END IS NULL ORDER BY created_at DESC, id DESC LIMIT 1"
            }
            RecordKind::Meeting => {
                "SELECT id FROM meetings WHERE CASE WHEN json_valid(metadata_json) THEN nullif(json_extract(metadata_json, '$.origin_device_id'), '') END IS NULL ORDER BY started_at DESC, id DESC LIMIT 1"
            }
            RecordKind::Walkthrough => {
                "SELECT record_id FROM record_refs WHERE record_kind='walkthrough' AND prefix = 'W' ORDER BY number DESC LIMIT 1"
            }
        };
        self.db
            .with_conn(|conn| Ok(conn.query_row(query, [], |row| row.get(0)).optional()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryRepository, NewHistoryEntry};
    use crate::meetings::{MeetingsRepository, NewMeeting};

    #[test]
    fn history_search_understands_short_references_and_aliases() {
        for (input, expected) in [
            ("rec 1", "R-001"),
            ("#Dictation001", "R-001"),
            ("u-10", "U-010"),
            ("File#12", "U-012"),
            ("#Wt_034", "W-034"),
            ("Walkthrough 1234", "W-1234"),
        ] {
            assert_eq!(transcription_reference(input).as_deref(), Some(expected));
        }
        for input in ["", "1", "#1", "R-000", "U+3", "W--1", "M-1", "W1000000000"] {
            assert_eq!(transcription_reference(input), None);
        }
    }

    #[test]
    fn numbers_are_stable_per_kind_and_never_reused() {
        let db = Database::in_memory().unwrap();
        let (history, refs) = (
            HistoryRepository::new(db.clone()),
            RefRepository::new(db.clone()),
        );
        let add = |source: &str| {
            history
                .insert(NewHistoryEntry {
                    raw_text: "x".into(),
                    source: Some(source.into()),
                    ..Default::default()
                })
                .unwrap()
                .id
        };
        let first = add("dictation");
        let upload = add("upload");
        let second = add("dictation");
        let get = |id: &str| refs.get(RecordKind::Transcription, id).unwrap().unwrap();
        assert_eq!(
            [get(&first), get(&upload), get(&second)],
            ["R-001", "U-001", "R-002"]
        );
        history.delete(&second).unwrap();
        assert_eq!(get(&add("dictation")), "R-003");

        let resolve = |t: &str| refs.resolve(RecordKind::Transcription, t).unwrap();
        assert_eq!(resolve("r-1"), Some(first.clone()));
        assert_eq!(resolve("U-001"), Some(upload));
        assert_eq!(resolve(&first), Some(first));
        assert_eq!(resolve("R-999"), None);
        assert_eq!(resolve("M-001"), None, "another kind's reference");

        let meeting = MeetingsRepository::new(db.clone())
            .create(NewMeeting {
                title: "M".into(),
                ..Default::default()
            })
            .unwrap()
            .id;
        for text in ["M-001", "#1", "1", "latest"] {
            assert_eq!(
                refs.resolve(RecordKind::Meeting, text).unwrap(),
                Some(meeting.clone()),
                "{text}"
            );
        }
        refs.assign_walkthrough("wt-a").unwrap();
        refs.assign_walkthrough("wt-b").unwrap();
        refs.assign_walkthrough("wt-a").unwrap();
        assert_eq!(refs.all(RecordKind::Walkthrough).unwrap()["wt-b"], "W-002");
        let transcript = history
            .insert_walkthrough(
                "wt-b",
                NewHistoryEntry {
                    raw_text: "Open the panel".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(get(&transcript.id), "W-002");
        assert_eq!(resolve("W-2"), Some(transcript.id.clone()));
        for term in ["W-002", "#wt2", "walkthrough 2"] {
            let page = history
                .list_matching(&Default::default(), crate::OriginFilter::All, term)
                .unwrap();
            assert_eq!(page.total, 1, "{term}");
            assert_eq!(page.entries[0].id, transcript.id);
        }
        assert_eq!(
            refs.resolve(RecordKind::Walkthrough, "latest")
                .unwrap()
                .as_deref(),
            Some("wt-b")
        );
        history.delete(&transcript.id).unwrap();
        assert_eq!(
            refs.resolve(RecordKind::Walkthrough, "W-002")
                .unwrap()
                .as_deref(),
            Some("wt-b")
        );
        assert_eq!(get(&add("dictation")), "R-004");
    }

    #[test]
    fn records_saved_earlier_are_numbered_oldest_first_after_kept_numbers() {
        let db = Database::in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute_batch(
                "DROP TRIGGER transcription_history_ref;
                 ALTER TABLE transcription_history ADD COLUMN ref_prefix TEXT;
                 ALTER TABLE transcription_history ADD COLUMN record_number INTEGER;
                 INSERT INTO transcription_history
                    (id, created_at, updated_at, raw_text, ref_prefix, record_number) VALUES
                    ('new', '2026-03-01', '2026-03-01', 'a', NULL, NULL),
                    ('old', '2026-01-01', '2026-01-01', 'b', NULL, NULL),
                    ('kept', '2026-02-01', '2026-02-01', 'c', 'R', 7);",
            )?;
            backfill(conn)?;
            backfill(conn)
        })
        .unwrap();
        let refs = RefRepository::new(db)
            .all(RecordKind::Transcription)
            .unwrap();
        assert_eq!(refs["kept"], "R-007");
        assert_eq!((&*refs["old"], &*refs["new"]), ("R-008", "R-009"));
    }
}
