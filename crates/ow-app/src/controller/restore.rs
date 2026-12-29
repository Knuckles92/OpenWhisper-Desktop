//! Checking and restoring backups, and importing the Python app's data.

use super::*;

impl AppController {
    pub fn inspect_backup(&self, path: &Path) -> ControllerResult<BackupInspection> {
        Ok(db_inspect_backup(path)?)
    }

    /// UI-facing camelCase `BackupArchiveInfo` wrapper for `create_backup` IPC.
    pub fn create_backup_info(
        &self,
        destination: Option<PathBuf>,
        include_recordings: bool,
    ) -> ControllerResult<BackupArchiveInfo> {
        let inspection = self.create_backup(destination, include_recordings)?;
        Ok(inspection.to_archive_info())
    }

    /// UI-facing camelCase `BackupArchiveInfo` wrapper for `inspect_backup` IPC.
    pub fn inspect_backup_info(&self, path: &Path) -> ControllerResult<BackupArchiveInfo> {
        let inspection = self.inspect_backup(path)?;
        Ok(inspection.to_archive_info())
    }

    pub fn stage_restore(&self, path: &Path) -> ControllerResult<RestoreStageOutcome> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Restore)?;
        let StagedRestore {
            stage_dir,
            stage_name,
            inspection,
        } = db_stage_restore(path, &self.paths.data_dir)?;
        Ok(RestoreStageOutcome {
            stage_name,
            stage_dir: stage_dir.display().to_string(),
            restart_required: true,
            inspection,
        })
    }

    /// Stage a sanitized backup restore returning `{ staged, message }` matching `ui/src/lib/ipc.ts`.
    pub fn stage_backup_restore(
        &self,
        path: &Path,
    ) -> ControllerResult<StageBackupRestoreResponse> {
        let outcome = self.stage_restore(path)?;
        Ok(StageBackupRestoreResponse {
            staged: true,
            message: format!(
                "Staged sanitized restore '{}' into {}. Restart OpenWhisper to apply atomically.",
                outcome.stage_name, outcome.stage_dir
            ),
        })
    }

    /// Stage a one-way sanitized import from an existing OpenWhisper data directory.
    pub fn import_openwhisper_data(
        &self,
        source_path: &Path,
        folders: ow_db::import::ImportFolders,
    ) -> ControllerResult<ImportOpenWhisperDataResponse> {
        let _guard = self
            .backup_gate
            .try_acquire_backup(BackupOperation::Import)?;
        let opts = ImportOptions {
            folders,
            cancel: Some(Arc::clone(&self.root_cancel_flag)),
            pid_is_alive: ow_platform::process::pid_is_alive,
            ..ImportOptions::default()
        };
        let report = stage_import(source_path, &self.paths.data_dir, &opts)?;

        // Staging does not change the active profile. Startup switches profiles.
        Ok(ImportOpenWhisperDataResponse {
            imported_entries: report.history_entries,
            imported_meetings: report.meetings,
            imported_dictionary: report.dictionary_terms,
            warnings: report.warnings,
        })
    }
}
