//! Moves saved recordings, meetings and walkthroughs when the user changes a save folder.
//!
//! Files, the database rows that name them and the setting change together. Until everything has
//! succeeded each original can still be restored, and a failure puts everything back.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::backup::{is_symlink_or_reparse, path_exists_no_follow};
use crate::connection::Database;
use crate::error::{DbError, DbResult};

mod meeting_folders;
pub use meeting_folders::{MeetingFolders, meeting_folder_name};

/// Keep an earlier Rust profile in place. A restored or new profile uses
/// Python's captures directory. Never rename or merge user folders at startup.
pub fn with_existing_captures(mut paths: ow_core::AppPaths) -> ow_core::AppPaths {
    let old = paths.data_dir.join("walkthroughs");
    if paths.walkthroughs_dir == paths.data_dir.join("captures")
        && !path_exists_no_follow(&paths.walkthroughs_dir)
        && old.is_dir()
        && !is_symlink_or_reparse(&old)
    {
        paths.walkthroughs_dir = old;
    }
    paths
}

/// What a save folder holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderKind {
    Recordings,
    Meetings,
    Captures,
}

/// One folder that is changing.
#[derive(Debug, Clone)]
pub struct FolderChange {
    pub kind: FolderKind,
    pub old: PathBuf,
    pub new: PathBuf,
}

/// How many items moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MoveReport {
    pub recordings: usize,
    pub meetings: usize,
    pub captures: usize,
}

/// Columns that hold absolute paths of saved files or meeting folders.
const PATH_COLUMNS: &[(&str, &str)] = &[
    ("transcription_history", "audio_path"),
    ("meetings", "spool_dir"),
    ("meeting_sessions", "spool_dir"),
    ("meeting_audio_chunks", "file_path"),
];

fn comparable(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().replace('/', "\\").to_lowercase())
    } else {
        path.to_path_buf()
    }
}

/// Whether `child` is `parent` or lies beneath it.
#[must_use]
pub fn is_same_or_inside(child: &Path, parent: &Path) -> bool {
    comparable(child).starts_with(comparable(parent))
}

/// Check a folder the user chose and create it if needed.
pub fn prepare_folder(raw: &str) -> DbResult<PathBuf> {
    let invalid = |message: &str| DbError::Validation(message.to_owned());
    let text = raw.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(invalid("Choose a folder."));
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(invalid("Choose a full folder path."));
    }
    // Drops `.` parts and trailing separators, so stored and scanned paths compare equal.
    let path: PathBuf = path.components().collect();
    if path
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(invalid("Choose a folder path without \"..\"."));
    }
    if is_symlink_or_reparse(&path) {
        return Err(invalid(
            "Links and junctions cannot be used as a save folder.",
        ));
    }
    if path.is_file() {
        return Err(invalid("That path is a file, not a folder."));
    }
    fs::create_dir_all(&path)?;
    let probe = path.join(format!(".ow-write-check-{}", uuid::Uuid::new_v4()));
    fs::File::create_new(&probe)?;
    fs::remove_file(&probe)?;
    Ok(path)
}

struct Transfer {
    from: PathBuf,
    to: PathBuf,
    /// Copied to another drive, so the original still exists until the end.
    copied: bool,
}

/// Transfers done so far. Dropping it unfinished puts every item back.
struct Journal {
    done: Vec<Transfer>,
    finished: bool,
}

impl Journal {
    fn transfer(&mut self, from: PathBuf, to: PathBuf) -> DbResult<()> {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let copied = if fs::rename(&from, &to).is_ok() {
            false
        } else {
            if let Err(err) = copy_all(&from, &to) {
                remove_all(&to);
                return Err(err);
            }
            true
        };
        self.done.push(Transfer { from, to, copied });
        Ok(())
    }

    /// Keep the new files and remove originals that were copied.
    fn finish(mut self) {
        self.finished = true;
        for item in self.done.iter().filter(|t| t.copied) {
            remove_all(&item.from);
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        for item in self.done.iter().rev() {
            if item.copied {
                remove_all(&item.to);
            } else if let Err(err) = fs::rename(&item.to, &item.from) {
                tracing::error!(
                    "Could not move {} back to {}: {err}",
                    item.to.display(),
                    item.from.display()
                );
            }
        }
    }
}

fn copy_all(from: &Path, to: &Path) -> DbResult<()> {
    let meta = fs::symlink_metadata(from)?;
    if is_symlink_or_reparse(from) {
        return Err(DbError::Validation(format!(
            "{} is a link and cannot be moved.",
            from.display()
        )));
    }
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if fs::copy(from, to)? != meta.len() {
        return Err(DbError::Validation(format!(
            "{} changed while it was being copied.",
            from.display()
        )));
    }
    Ok(())
}

fn remove_all(path: &Path) {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    if let Err(err) = result
        && path_exists_no_follow(path)
    {
        tracing::warn!("Could not remove {}: {err}", path.display());
    }
}

/// `name`, or `name-2`, `name-3`… when that is taken.
fn free_path(folder: &Path, name: &Path) -> PathBuf {
    let direct = folder.join(name);
    if !path_exists_no_follow(&direct) {
        return direct;
    }
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let ext = name
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2_u32..)
        .map(|n| folder.join(format!("{stem}-{n}{ext}")))
        .find(|p| !path_exists_no_follow(p))
        .unwrap_or(direct)
}

/// The items of `change.old` that belong to the app, with their new places.
fn plan(db: &Database, change: &FolderChange) -> DbResult<Vec<PathBuf>> {
    let mut out = Vec::new();
    if is_symlink_or_reparse(&change.old) || is_symlink_or_reparse(&change.new) {
        return Err(DbError::Validation(
            "Cannot move recordings through a link or junction.".into(),
        ));
    }
    let owners = if change.kind == FolderKind::Meetings {
        Some(meeting_folders::Owners::read(db, &[&change.old])?)
    } else {
        None
    };
    if !change.old.is_dir() {
        if owners
            .as_ref()
            .is_some_and(|o| o.assignments(&change.old).next().is_some())
        {
            return Err(DbError::Validation(
                "Reconnect the meeting recordings drive before moving files, or leave them in place.".into(),
            ));
        }
        return Ok(out);
    }
    for entry in fs::read_dir(&change.old)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        let name = PathBuf::from(entry.file_name());
        let wanted = match change.kind {
            FolderKind::Recordings => {
                kind.is_file()
                    && name
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            }
            // A custom folder can contain unrelated user directories, exports,
            // and paired recordings. Only move folders held by one local row.
            FolderKind::Meetings => {
                kind.is_dir()
                    && name != Path::new("devices")
                    && !is_symlink_or_reparse(&path)
                    && owners.as_ref().is_some_and(|o| o.local_id(&path).is_some())
            }
            FolderKind::Captures => {
                kind.is_dir()
                    && name != Path::new("devices")
                    && ["walkthrough_meta.json", "walkthrough.json", "draft.json"]
                        .iter()
                        .any(|f| path.join(f).is_file())
            }
        };
        if wanted {
            out.push(path);
        }
    }
    Ok(out)
}

/// Move everything in `changes`, point the database at the new places, then run `save`, which
/// stores the setting. Nothing changes unless all three succeed.
pub fn move_saved_files(
    db: &Database,
    changes: &[FolderChange],
    save: impl FnOnce() -> Result<(), String>,
) -> DbResult<MoveReport> {
    for change in changes {
        if change.kind == FolderKind::Recordings {
            continue;
        }
        let old = crate::backup::resolve_path(&change.old);
        let new = crate::backup::resolve_path(&change.new);
        if is_same_or_inside(&new, &old) || is_same_or_inside(&old, &new) {
            return Err(DbError::Validation(
                "Choose a folder that is not inside the current one.".to_owned(),
            ));
        }
    }
    let mut report = MoveReport::default();
    let mut journal = Journal {
        done: Vec::new(),
        finished: false,
    };
    for change in changes {
        for from in plan(db, change)? {
            // A previously moved item might have taken this item's name.
            let to = free_path(
                &change.new,
                Path::new(from.file_name().expect("directory entry")),
            );
            journal.transfer(from, to)?;
            match change.kind {
                FolderKind::Recordings => report.recordings += 1,
                FolderKind::Meetings => report.meetings += 1,
                FolderKind::Captures => report.captures += 1,
            }
        }
    }
    // An imported profile can use the physical spelling of the same root,
    // e.g. /private/var rather than /var. Resolve only trusted source roots.
    let mut moved: HashMap<PathBuf, &Path> = HashMap::new();
    let aliases: HashMap<_, _> = changes
        .iter()
        .map(|change| {
            (
                change.old.as_path(),
                crate::backup::resolve_path(&change.old),
            )
        })
        .collect();
    for item in &journal.done {
        moved.insert(comparable(&item.from), item.to.as_path());
        if let (Some(root), Some(name)) = (
            item.from.parent().and_then(|root| aliases.get(root)),
            item.from.file_name(),
        ) {
            moved.insert(comparable(&root.join(name)), item.to.as_path());
        }
    }
    db.with_tx(|tx| {
        for (table, column) in PATH_COLUMNS {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                [table, column],
                |row| row.get(0),
            )?;
            if !exists {
                continue;
            }
            let rows: Vec<(i64, String)> = tx
                .prepare(&format!(
                    "SELECT rowid, {column} FROM {table} WHERE {column} IS NOT NULL"
                ))?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (rowid, text) in rows {
                if let Some(path) = relocated(Path::new(&text), &moved) {
                    tx.execute(
                        &format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2"),
                        rusqlite::params![path.to_string_lossy(), rowid],
                    )?;
                }
            }
        }
        save().map_err(DbError::Validation)
    })?;
    journal.finish();
    Ok(report)
}

/// Where `path` is now, when it or a folder above it moved.
fn relocated(path: &Path, moved: &HashMap<PathBuf, &Path>) -> Option<PathBuf> {
    path.ancestors().find_map(|above| {
        let target = moved.get(&comparable(above))?;
        let rest = path.strip_prefix(above).ok()?;
        Some(if rest.as_os_str().is_empty() {
            target.to_path_buf()
        } else {
            target.join(rest)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryRepository, NewHistoryEntry};
    use crate::meetings::{MeetingsRepository, NewMeeting};

    struct Profile {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        db: Database,
        entry: String,
        meeting: String,
    }

    fn profile() -> Profile {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let db = Database::in_memory().unwrap();
        fs::create_dir_all(root.join("rec/devices/a")).unwrap();
        fs::create_dir_all(root.join("meet/m1")).unwrap();
        fs::create_dir_all(root.join("cap/wt-1")).unwrap();
        fs::write(root.join("rec/recording_1.wav"), b"one").unwrap();
        fs::write(root.join("rec/notes.txt"), b"mine").unwrap();
        fs::write(root.join("meet/m1/mic.wav"), b"mic").unwrap();
        fs::write(root.join("cap/wt-1/walkthrough_meta.json"), b"{}").unwrap();
        let entry = HistoryRepository::new(db.clone())
            .insert(NewHistoryEntry {
                raw_text: "hi".into(),
                audio_path: Some(root.join("rec/recording_1.wav").display().to_string()),
                ..Default::default()
            })
            .unwrap()
            .id;
        let meeting = MeetingsRepository::new(db.clone())
            .create(NewMeeting {
                title: "M".into(),
                spool_dir: Some(root.join("meet/m1").display().to_string()),
                ..Default::default()
            })
            .unwrap()
            .id;
        Profile {
            _tmp: tmp,
            root,
            db,
            entry,
            meeting,
        }
    }

    fn changes(root: &Path) -> Vec<FolderChange> {
        [
            (FolderKind::Recordings, "rec"),
            (FolderKind::Meetings, "meet"),
            (FolderKind::Captures, "cap"),
        ]
        .map(|(kind, name)| FolderChange {
            kind,
            old: root.join(name),
            new: root.join("new").join(name),
        })
        .to_vec()
    }

    #[test]
    fn meeting_storage_moves_only_unique_local_recording_folders() {
        let p = profile();
        let repo = MeetingsRepository::new(p.db.clone());
        for id in ["paired", "notes", "shared", "devices"] {
            fs::create_dir(p.root.join("meet").join(id)).unwrap();
        }
        for (id, folder) in [
            ("paired", "paired"),
            ("first", "shared"),
            ("second", "shared"),
        ] {
            repo.create(NewMeeting {
                id: Some(id.into()),
                title: id.into(),
                metadata_json: (id == "paired").then(|| r#"{"origin_device_id":"client"}"#.into()),
                spool_dir: Some(p.root.join("meet").join(folder).display().to_string()),
                ..Default::default()
            })
            .unwrap();
        }
        let report = move_saved_files(&p.db, &changes(&p.root), || Ok(())).unwrap();
        assert_eq!(report.meetings, 1);
        for id in ["paired", "notes", "shared", "devices"] {
            assert!(p.root.join("meet").join(id).is_dir());
            assert!(!p.root.join("new/meet").join(id).exists());
        }
    }

    #[test]
    fn moving_updates_history_and_meetings_and_leaves_other_files() {
        let p = profile();
        fs::create_dir_all(p.root.join("new/rec")).unwrap();
        fs::write(p.root.join("new/rec/recording_1.wav"), b"other").unwrap();
        let report = move_saved_files(&p.db, &changes(&p.root), || Ok(())).unwrap();
        assert_eq!(
            (report.recordings, report.meetings, report.captures),
            (1, 1, 1)
        );

        let audio = HistoryRepository::new(p.db.clone())
            .get(&p.entry)
            .unwrap()
            .unwrap()
            .audio_path
            .unwrap();
        assert!(audio.ends_with("recording_1-2.wav"), "{audio}");
        assert_eq!(fs::read(audio).unwrap(), b"one");
        let spool = MeetingsRepository::new(p.db.clone())
            .get(&p.meeting)
            .unwrap()
            .unwrap()
            .spool_dir
            .unwrap();
        assert!(Path::new(&spool).join("mic.wav").is_file());
        assert!(p.root.join("rec/notes.txt").is_file());
        assert!(p.root.join("rec/devices/a").is_dir());
    }

    #[test]
    fn a_setting_that_cannot_be_saved_puts_everything_back() {
        let p = profile();
        let result = move_saved_files(&p.db, &changes(&p.root), || Err("disk full".to_owned()));
        assert!(result.unwrap_err().to_string().contains("disk full"));
        for file in [
            "rec/recording_1.wav",
            "meet/m1/mic.wav",
            "cap/wt-1/walkthrough_meta.json",
        ] {
            assert!(p.root.join(file).is_file(), "{file} was not put back");
        }
        let audio = HistoryRepository::new(p.db.clone())
            .get(&p.entry)
            .unwrap()
            .unwrap()
            .audio_path
            .unwrap();
        assert!(Path::new(&audio).is_file());
    }

    #[test]
    fn copied_items_are_restored_or_removed_like_renamed_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::create_dir_all(from.join("deep")).unwrap();
        fs::write(from.join("deep/x"), b"x").unwrap();
        copy_all(&from, &to).unwrap();
        let journal = |finished| Journal {
            done: vec![Transfer {
                from: from.clone(),
                to: to.clone(),
                copied: true,
            }],
            finished,
        };
        drop(journal(false));
        assert!(from.join("deep/x").is_file() && !to.exists());
        copy_all(&from, &to).unwrap();
        journal(false).finish();
        assert!(to.join("deep/x").is_file() && !from.exists());
    }

    #[test]
    fn unusable_folders_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, b"").unwrap();
        for bad in ["", "relative/folder", &file.display().to_string()] {
            assert!(prepare_folder(bad).is_err(), "{bad}");
        }
        let nested = FolderChange {
            kind: FolderKind::Meetings,
            old: tmp.path().join("m"),
            new: tmp.path().join("m/inner"),
        };
        assert!(move_saved_files(&Database::in_memory().unwrap(), &[nested], || Ok(())).is_err());
    }
}
