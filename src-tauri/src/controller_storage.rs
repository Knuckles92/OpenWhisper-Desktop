//! Save folders for recordings, meetings and walkthroughs.

use std::fs;
use std::path::{Path, PathBuf};

use ow_core::AppSettings;
use ow_core::identity::SaveFolders;
use ow_db::BackupOperation;
use ow_db::storage::{FolderChange, FolderKind, MoveReport, move_saved_files, prepare_folder};
use ow_remote::host_folders::{HostFolderChange, HostFolderState};
use serde::Serialize;

use crate::controller::{AppController, ControllerError, ControllerResult};

/// Mirrors `SaveFolderInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SaveFolderInfo {
    /// `recordings`, `meetings` or `captures`.
    pub kind: &'static str,
    pub path: String,
    /// `default`, `main` or `custom`.
    pub source: &'static str,
    pub items: usize,
    pub bytes: u64,
}

/// Mirrors `SaveFoldersState` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SaveFoldersState {
    /// The main save folder, or "" for the data folder.
    pub main: String,
    pub data_root: String,
    pub folders: Vec<SaveFolderInfo>,
    /// What the change that returned this state moved.
    pub moved: MoveReport,
}

/// What one paired computer keeps here. Mirrors `HostStorage` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostStorage {
    pub device_id: String,
    pub name: String,
    pub records: usize,
    pub bytes: u64,
}

impl AppController {
    pub(crate) fn meeting_folders(&self) -> ControllerResult<ow_db::storage::MeetingFolders> {
        Ok(ow_db::storage::MeetingFolders::load(
            &self.database,
            &self.save_folders().meetings,
            &self.paths.meetings_dir,
        )?)
    }

    /// Records paired computers keep here, largest first. Reads every file entry.
    #[must_use]
    pub fn host_storage(&self) -> Vec<HostStorage> {
        let devices = self.core_settings_snapshot().remote.remote_host_devices;
        let mut out: Vec<HostStorage> = self
            .remote_host_record_store()
            .usage()
            .into_iter()
            .map(|(id, used)| HostStorage {
                name: devices
                    .iter()
                    .find(|d| d["id"].as_str() == Some(&id))
                    .and_then(|d| d["name"].as_str())
                    .unwrap_or("A computer no longer paired")
                    .to_owned(),
                device_id: id,
                records: used.count,
                bytes: used.bytes,
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.bytes));
        out
    }

    pub fn host_folders(&self) -> HostFolderState {
        self.remote_host_record_store()
            .folder_state(&self.paths, &self.core_settings_snapshot())
    }

    pub fn recover_host_records(
        self: &std::sync::Arc<Self>,
        owner_id: &str,
        device_id: &str,
    ) -> ControllerResult<HostFolderState> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Backup)
            .map_err(|_| busy())?;
        let registry = self.servers().host_devices(self);
        self.remote_host_record_store()
            .recover_device_records(&registry, owner_id, device_id)
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        Ok(self.host_folders())
    }

    pub fn set_host_folder(&self, change: HostFolderChange) -> ControllerResult<HostFolderState> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Backup)
            .map_err(|_| busy())?;
        let snapshot = self.core_settings_snapshot();
        let moved = self
            .remote_host_record_store()
            .change_folder(&self.paths, &snapshot, &change, |folders| {
                self.commit_core_settings(|current| {
                    let mut next = current.clone();
                    folders.apply_to(&mut next);
                    Ok(next)
                })
                .map_err(|e| ow_remote::RemoteError::InvalidInput(e.to_string()))
            })
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let mut state = self.host_folders();
        state.moved = moved;
        Ok(state)
    }

    /// Delete everything one computer keeps here.
    pub fn delete_host_storage(&self, device_id: &str) -> ControllerResult<Vec<HostStorage>> {
        self.remote_host_record_store()
            .delete_owner(device_id)
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        Ok(self.host_storage())
    }

    /// Where files are saved now.
    #[must_use]
    pub fn save_folders(&self) -> SaveFolders {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SaveFolders::resolve(&self.paths, &settings.general)
    }

    /// Save folders outside the data folder, for backups.
    pub(crate) fn external_save_folders(&self, include_recordings: bool) -> Vec<(String, PathBuf)> {
        ow_remote::host_folders::HostFolders::backup_folders(
            &self.paths,
            &self.core_settings_snapshot(),
            include_recordings,
        )
    }

    /// Folders with their size on disk. Reads every file entry, so call it off the UI thread.
    #[must_use]
    pub fn describe_save_folders(&self) -> SaveFoldersState {
        let general = self.core_settings_snapshot().general;
        let now = SaveFolders::resolve(&self.paths, &general);
        let source = |own: &str| {
            if !own.trim().is_empty() {
                "custom"
            } else if !general.save_directory.trim().is_empty() {
                "main"
            } else {
                "default"
            }
        };
        let info = |kind, path: &Path, own: &str| {
            let (items, bytes) = if kind == "meetings" {
                self.meeting_folders().map_or((0, 0), |folders| {
                    usage(path, |dir| folders.owns_current(dir))
                })
            } else {
                usage(path, |_| true)
            };
            SaveFolderInfo {
                kind,
                path: path.display().to_string(),
                source: source(own),
                items,
                bytes,
            }
        };
        SaveFoldersState {
            main: general.save_directory.clone(),
            data_root: self.paths.data_dir.display().to_string(),
            folders: vec![
                info("recordings", &now.recordings, &general.recordings_directory),
                info("meetings", &now.meetings, &general.meetings_directory),
                info("captures", &now.captures, &general.captures_directory),
            ],
            moved: MoveReport::default(),
        }
    }

    /// Change the main folder (`main`) or one folder. An empty `path` goes back to its default.
    pub fn set_save_folder(
        &self,
        kind: &str,
        path: &str,
        move_existing: bool,
    ) -> ControllerResult<SaveFoldersState> {
        let folder = if path.trim().is_empty() {
            String::new()
        } else {
            prepare_folder(path)
                .map_err(folder_error)?
                .display()
                .to_string()
        };
        // Hold new recordings, meetings and backups off until the files have settled.
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Backup)
            .map_err(|_| busy())?;
        if self.capture_active() || self.meetings.engine.lifecycle_state().is_busy() {
            return Err(busy());
        }
        let gate = self.remote_host_record_store().gate();
        let _pause = gate
            .pause(std::time::Duration::from_secs(10))
            .map_err(|_| busy())?;
        let edit = |settings: &mut AppSettings| -> ControllerResult<()> {
            let general = &mut settings.general;
            *match kind {
                "main" => &mut general.save_directory,
                "recordings" => &mut general.recordings_directory,
                "meetings" => &mut general.meetings_directory,
                "captures" => &mut general.captures_directory,
                _ => {
                    return Err(ControllerError::InvalidInput(format!(
                        "Unknown save folder: {kind}"
                    )));
                }
            } = folder.clone();
            Ok(())
        };
        let before = self.save_folders();
        let current = self.core_settings_snapshot();
        let mut next = current.clone();
        edit(&mut next)?;
        ow_remote::host_folders::HostFolders::local_folder_change(&self.paths, &current, &mut next)
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        let after = SaveFolders::resolve(&self.paths, &next.general);
        let changes: Vec<FolderChange> = [
            (FolderKind::Recordings, before.recordings, after.recordings),
            (
                FolderKind::Meetings,
                before.meetings.clone(),
                after.meetings,
            ),
            (FolderKind::Captures, before.captures, after.captures),
        ]
        .into_iter()
        .filter(|(_, old, new)| old != new)
        .map(|(kind, old, new)| FolderChange { kind, old, new })
        .collect();
        for change in &changes {
            prepare_folder(&change.new.to_string_lossy()).map_err(folder_error)?;
        }
        // Meetings without a stored folder live under the current one, so name it before it changes.
        if changes.iter().any(|c| c.kind == FolderKind::Meetings) {
            self.pin_meeting_folders(&before.meetings)?;
            if !move_existing {
                self.meeting_folders()?.remember_current()?;
            }
        }

        let save = || {
            self.commit_core_settings(|current| {
                let mut next = current.clone();
                edit(&mut next)?;
                ow_remote::host_folders::HostFolders::local_folder_change(
                    &self.paths,
                    current,
                    &mut next,
                )
                .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
                Ok(next)
            })
        };
        let moved = if move_existing {
            move_saved_files(&self.database, &changes, || {
                save().map_err(|err| err.to_string())
            })
            .map_err(folder_error)?
        } else {
            save()?;
            MoveReport::default()
        };
        if changes.iter().any(|c| c.kind == FolderKind::Captures) {
            let mut list = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *list = Self::load_persisted_walkthroughs(&self.save_folders().captures);
        }
        Ok(SaveFoldersState {
            moved,
            ..self.describe_save_folders()
        })
    }

    fn pin_meeting_folders(&self, root: &Path) -> ControllerResult<()> {
        self.database.with_tx(|tx| {
            let ids: Vec<String> = tx
                .prepare("SELECT id FROM meetings WHERE (spool_dir IS NULL OR spool_dir = '')
                  AND CASE WHEN json_valid(metadata_json) THEN nullif(json_extract(metadata_json, '$.origin_device_id'), '') END IS NULL")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            for id in ids {
                if !ow_core::host_records::valid_record_id(&id) {continue;}
                let folder = root.join(&id);
                if folder.symlink_metadata().is_ok_and(|m|m.is_dir()) {
                    tx.execute(
                        "UPDATE meetings SET spool_dir = ?1 WHERE id = ?2",
                        [folder.to_string_lossy().as_ref(), &id],
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }
}

/// Show what the user can fix without the database wording around it.
fn folder_error(err: ow_db::DbError) -> ControllerError {
    match err {
        ow_db::DbError::Validation(message) => ControllerError::InvalidInput(message),
        ow_db::DbError::Io(err) => {
            ControllerError::InvalidInput(format!("That folder cannot be used: {err}"))
        }
        other => ControllerError::Database(other),
    }
}

fn busy() -> ControllerError {
    ControllerError::Busy(
        "Finish the current recording, meeting or backup before changing save folders.".to_owned(),
    )
}

/// Top-level items and total bytes, without following links.
fn usage(folder: &Path, include: impl Fn(&Path) -> bool) -> (usize, u64) {
    fn bytes(path: &Path) -> u64 {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return 0;
        };
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
            return 0;
        }
        if !meta.is_dir() {
            return if meta.is_file() { meta.len() } else { 0 };
        }
        fs::read_dir(path).map_or(0, |entries| {
            entries.flatten().map(|e| bytes(&e.path())).sum()
        })
    }
    fs::read_dir(folder).map_or((0, 0), |entries| {
        entries
            .flatten()
            .filter(|e| include(&e.path()))
            .fold((0, 0), |(n, sum), e| (n + 1, sum + bytes(&e.path())))
    })
}
