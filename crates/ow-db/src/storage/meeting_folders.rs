//! Local recording ownership across user-requested changes of save folder.
use super::{Database, DbError, DbResult, comparable};
use crate::backup::{
    is_regular_file, is_symlink_or_reparse, path_exists_no_follow, resolve_path, write_bytes_atomic,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

/// The recording keeps its ID when a folder move adds a collision suffix.
pub fn meeting_folder_name(id: &str, mut name: &str) -> bool {
    if !ow_core::host_records::valid_record_id(id) || name.eq_ignore_ascii_case("devices") {
        return false;
    }
    loop {
        if name == id || Some(name) == id.get(..12) {
            return true;
        }
        let Some((base, suffix)) = name.rsplit_once('-') else {
            return false;
        };
        if !suffix
            .parse::<u32>()
            .is_ok_and(|n| n >= 2 && n.to_string() == suffix)
        {
            return false;
        }
        name = base;
    }
}

#[derive(Default)]
pub(super) struct Owners {
    aliases: HashMap<PathBuf, PathBuf>,
    by_path: HashMap<PathBuf, Option<String>>,
    by_id: HashMap<String, PathBuf>,
}

impl Owners {
    pub(super) fn read(db: &Database, roots: &[&Path]) -> DbResult<Self> {
        db.with_conn(|conn| Self::from_connection(conn, roots))
    }

    fn from_connection(conn: &rusqlite::Connection, roots: &[&Path]) -> DbResult<Self> {
        let mut owners = Self::default();
        // Resolve trusted folder selections, never a path from an imported row.
        for root in roots {
            if is_symlink_or_reparse(root) {
                continue;
            }
            let resolved = comparable(&resolve_path(root));
            owners.aliases.insert(comparable(root), resolved.clone());
            owners.aliases.insert(resolved.clone(), resolved);
        }
        let mut args = Vec::new();
        let local = crate::OriginFilter::LocalOnly
            .predicate(conn, "meetings", "m", &mut args)?
            .unwrap_or_else(|| "1".into());
        let mut query = conn.prepare(&format!(
            "SELECT id,spool_dir,{local} FROM meetings m
            WHERE spool_dir IS NOT NULL AND spool_dir!=''"
        ))?;
        let mut rows = query.query(rusqlite::params_from_iter(args))?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let path = PathBuf::from(row.get::<_, String>(1)?);
            let key = owners.key(&path);
            let local: bool = row.get(2)?;
            owners.by_id.insert(id.clone(), path);
            owners
                .by_path
                .entry(key)
                .and_modify(|owner| *owner = None)
                .or_insert(local.then_some(id));
        }
        Ok(owners)
    }

    fn key(&self, path: &Path) -> PathBuf {
        let path = comparable(path);
        if let Some(root) = path.parent().and_then(|p| self.aliases.get(p))
            && let Some(name) = path.file_name()
        {
            return root.join(name);
        }
        path
    }

    pub(super) fn local_id(&self, path: &Path) -> Option<&str> {
        self.by_path.get(&self.key(path))?.as_deref()
    }

    /// Match a previously approved root without opening any paths supplied by
    /// the database. A detached drive cannot be enumerated. Ownership, the
    /// exact parent and the recording name must all agree.
    pub(super) fn assignments(&self, root: &Path) -> impl Iterator<Item = (&String, &PathBuf)> {
        let approved = self.aliases.get(&comparable(root));
        self.by_id.iter().filter(move |(id, dir)| {
            approved.is_some()
                && dir.parent().and_then(|p| self.aliases.get(&comparable(p))) == approved
                && self.local_id(dir) == Some(id.as_str())
                && dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| meeting_folder_name(id, n))
        })
    }
}

/// Explicitly kept recordings are remembered in a profile-local file, outside
/// backup/import members. A database alone cannot grant access to another root.
pub struct MeetingFolders {
    owners: Owners,
    record: PathBuf,
    retained: BTreeMap<String, PathBuf>,
    roots: Vec<PathBuf>,
}

impl MeetingFolders {
    pub fn load(db: &Database, current: &Path, default: &Path) -> DbResult<Self> {
        Self::with_owners(Owners::read(db, &[current, default])?, current, default)
    }

    fn record_path(default: &Path) -> PathBuf {
        default.with_file_name(".ow-retained-meetings.json")
    }

    /// Use the same snapshot as the backup. CLI backups may have no open app
    /// database, and opening the original here would run migrations on it.
    pub(crate) fn append_retained(
        snapshot: &Path,
        default: &Path,
        external: &mut Vec<(String, PathBuf)>,
    ) -> DbResult<()> {
        if !path_exists_no_follow(&Self::record_path(default)) {
            return Ok(());
        }
        let current = external
            .iter()
            .find(|(group, _)| group == "meetings")
            .map_or(default, |(_, path)| path.as_path());
        let conn = rusqlite::Connection::open_with_flags(
            snapshot,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let owners = Owners::from_connection(&conn, &[current, default])?;
        let folders = Self::with_owners(owners, current, default)?;
        let mut taken = std::collections::HashSet::new();
        for dir in folders.retained() {
            let key = folders.owners.key(dir);
            // Switching back to a previous folder makes these files part of
            // the regular backup again.
            if key
                .parent()
                .is_some_and(|p| folders.owners.aliases.contains_key(p))
            {
                continue;
            }
            let name = dir.file_name().unwrap().to_string_lossy();
            if !dir.is_dir() {
                return Err(DbError::Validation(format!(
                    "Reconnect the saved meeting folder for {name} before backing up recordings."
                )));
            }
            if !taken.insert(name.to_lowercase())
                || folders
                    .roots()
                    .iter()
                    .any(|root| path_exists_no_follow(&root.join(name.as_ref())))
            {
                return Err(DbError::Validation(format!(
                    "Two meeting folders would share the backup name {name}."
                )));
            }
            external.push((format!("meetings/{name}"), dir.clone()));
        }
        Ok(())
    }

    fn with_owners(owners: Owners, current: &Path, default: &Path) -> DbResult<Self> {
        let record = Self::record_path(default);
        let mut retained: BTreeMap<String, PathBuf> = if is_regular_file(&record) {
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(&record)?))?
        } else if path_exists_no_follow(&record) {
            return Err(DbError::Validation(
                "The list of retained meetings is unavailable.".into(),
            ));
        } else {
            BTreeMap::new()
        };
        retained.retain(|id, dir| owners.local_id(dir) == Some(id.as_str()));
        let mut roots = vec![current.to_owned()];
        if owners.aliases.get(&comparable(current)) != owners.aliases.get(&comparable(default)) {
            roots.push(default.to_owned());
        }
        Ok(Self {
            owners,
            record,
            retained,
            roots,
        })
    }

    /// Called only when switching away from a user-selected location without
    /// a move. Store individual assignments, not permission to scan a whole disk.
    pub fn remember_current(&mut self) -> DbResult<()> {
        let root = &self.roots[0];
        if self.roots.len() == 1 || is_symlink_or_reparse(root) {
            return Ok(());
        }
        let mut changed = false;
        if !root.try_exists()? {
            // The user chose to leave recordings behind and can still save
            // future meetings elsewhere while the old drive is disconnected.
            for (id, dir) in self.owners.assignments(root) {
                self.retained.insert(id.clone(), dir.clone());
                changed = true;
            }
        } else {
            for entry in std::fs::read_dir(root)? {
                let entry = entry?;
                let dir = entry.path();
                if let Some(id) = self.owners.local_id(&dir)
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| meeting_folder_name(id, name))
                    && entry.file_type()?.is_dir()
                    && !is_symlink_or_reparse(&dir)
                {
                    // Keep the original database spelling, including a resolved
                    // parent on macOS. The old root will no longer be in aliases.
                    self.retained
                        .insert(id.to_owned(), self.owners.by_id[id].clone());
                    changed = true;
                }
            }
        }
        if changed {
            write_bytes_atomic(&self.record, &serde_json::to_vec(&self.retained)?)
                .map_err(|err| DbError::Validation(err.to_string()))?;
        }
        Ok(())
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
    pub fn retained(&self) -> impl Iterator<Item = &PathBuf> {
        self.retained
            .iter()
            .filter(|(id, dir)| self.allows(id, dir))
            .map(|(_, dir)| dir)
    }

    /// Missing individual recordings at an accessible location do not mean
    /// the drive is disconnected. Never scan siblings of a retained folder.
    pub fn disconnected(&self) -> BTreeMap<String, PathBuf> {
        let mut missing = BTreeMap::new();
        for root in &self.roots {
            if matches!(root.try_exists(), Ok(false)) {
                for (id, dir) in self.owners.assignments(root) {
                    if self.allows(id, dir) {
                        missing.insert(id.clone(), dir.clone());
                    }
                }
            }
        }
        for (id, dir) in &self.retained {
            if self.allows(id, dir)
                && dir
                    .parent()
                    .is_some_and(|root| matches!(root.try_exists(), Ok(false)))
            {
                missing.insert(id.clone(), dir.clone());
            }
        }
        missing
    }

    /// Count only the local folders eligible to move from this location.
    pub fn owns_current(&self, dir: &Path) -> bool {
        dir.parent() == Some(self.roots[0].as_path())
            && dir.file_name().is_some_and(|n| n != "devices")
            && self.owners.local_id(dir).is_some()
            && !is_symlink_or_reparse(dir)
            && dir.is_dir()
    }

    /// Includes paused, interrupted, paired and ambiguous assignments, even
    /// when a Python session only uses the first twelve bytes of its ID.
    pub fn has_assignment(&self, dir: &Path) -> bool {
        self.owners.by_path.contains_key(&self.owners.key(dir))
    }

    pub fn allows(&self, id: &str, dir: &Path) -> bool {
        if !dir.is_absolute()
            || dir.components().any(|part| part == Component::ParentDir)
            || !dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|name| meeting_folder_name(id, name))
        {
            return false;
        }
        let Some(parent) = dir.parent() else {
            return false;
        };
        let key = self.owners.key(dir);
        if !self.owners.aliases.contains_key(&comparable(parent))
            && !self
                .retained
                .get(id)
                .is_some_and(|p| self.owners.key(p) == key)
        {
            return false;
        }
        if self
            .owners
            .by_id
            .get(id)
            .is_some_and(|saved| self.owners.key(saved) != key)
            || self
                .owners
                .by_path
                .get(&key)
                .is_some_and(|owner| owner.as_deref() != Some(id))
        {
            return false;
        }
        !is_symlink_or_reparse(parent) && !is_symlink_or_reparse(dir)
    }
}
