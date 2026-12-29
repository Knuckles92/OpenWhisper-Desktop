//! Both manual and scheduled archives use the same database snapshot and transfer gates.

use super::*;
use ow_db::{BackupFrequency, BackupManager, BackupSchedule};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiBackupStatus {
    pub frequency: BackupFrequency,
    pub destination: PathBuf,
    pub retention_count: usize,
    pub last_backup: Option<BackupArchiveInfo>,
    pub next_backup_at: Option<i64>,
    pub last_error: String,
}

impl UiBackupStatus {
    fn read(manager: &BackupManager) -> Self {
        let schedule = manager.schedule();
        Self {
            frequency: schedule.frequency,
            destination: schedule.destination.clone(),
            retention_count: schedule.retention_count,
            last_backup: schedule
                .last_backup
                .as_ref()
                .map(BackupInspection::to_archive_info),
            next_backup_at: schedule
                .next_backup_at(Utc::now(), manager.retry_after())
                .map(|dt| dt.timestamp()),
            last_error: manager.last_error().into(),
        }
    }
}

impl AppController {
    fn backup_manager(&self) -> ControllerResult<std::sync::MutexGuard<'_, BackupManager>> {
        self.backups.try_lock().map_err(|_| {
            ControllerError::Busy("Wait for the current backup operation to finish.".into())
        })
    }

    pub fn backup_status(&self) -> ControllerResult<UiBackupStatus> {
        let manager = self.backup_manager()?;
        Ok(UiBackupStatus::read(&manager))
    }

    pub fn set_backup_schedule(
        &self,
        frequency: BackupFrequency,
        retention_count: usize,
        destination: PathBuf,
    ) -> ControllerResult<UiBackupStatus> {
        let mut manager = self.backup_manager()?;
        if frequency != BackupFrequency::Off {
            BackupSchedule::validate_storage(
                &destination,
                &self.paths.data_dir,
                &self.external_save_folders(true),
            )?;
        }
        manager.set_schedule(frequency, retention_count, destination)?;
        let status = UiBackupStatus::read(&manager);
        drop(manager);
        self.emit_ui_event("backup:changed", json!(status));
        Ok(status)
    }

    pub(crate) fn start_backup_scheduler(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let period = Duration::from_secs(60);
            let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let Some(controller) = weak.upgrade() else {
                    break;
                };
                if controller.is_shutting_down() {
                    break;
                }
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    if let Err(err) = controller.run_scheduled_backup_with_clock(Utc::now) {
                        warn!("Automatic backup failed: {err}");
                    }
                })
                .await;
            }
        });
    }

    pub fn run_scheduled_backup(
        &self,
        now: DateTime<Utc>,
    ) -> ControllerResult<Option<BackupInspection>> {
        self.run_scheduled_backup_with_clock(|| now)
    }

    fn run_scheduled_backup_with_clock(
        &self,
        clock: impl Fn() -> DateTime<Utc>,
    ) -> ControllerResult<Option<BackupInspection>> {
        let activity = self
            .activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot();
        if self.is_shutting_down()
            || !self.backup_gate.is_idle()
            || activity.component_installing
            || activity.refuse_backup("OpenWhisper").is_some()
        {
            return Ok(None);
        }
        let Ok(manager) = self.backup_manager() else {
            return Ok(None);
        };
        if !manager.schedule().is_due(clock(), manager.retry_after()) {
            return Ok(None);
        }
        self.write_backup(manager, true, |manager, options| {
            manager
                .run_scheduled_tick_with_clock(options, clock)
                .map(|result| result.map(|r| r.inspection))
        })
    }

    /// Do not reserve the database or pause transfers while the chooser is open.
    pub fn save_backup_archive(
        &self,
        include_recordings: bool,
    ) -> ControllerResult<Option<BackupArchiveInfo>> {
        let folder = self.backup_status()?.destination;
        let suggested = if folder.is_absolute() && folder.is_dir() {
            folder.join("OpenWhisper-backup.owbackup")
        } else {
            PathBuf::from("OpenWhisper-backup.owbackup")
        };
        let Some(destination) = self
            .file_picker
            .pick_export_destination(&suggested.to_string_lossy(), "owbackup")
            .map_err(ControllerError::InvalidInput)?
        else {
            return Ok(None);
        };
        if !destination.is_absolute() {
            return Err(ControllerError::InvalidInput(
                "Choose an absolute backup file path.".into(),
            ));
        }
        self.create_backup_info(Some(destination), include_recordings)
            .map(Some)
    }

    pub fn create_backup(
        &self,
        destination: Option<PathBuf>,
        include_recordings: bool,
    ) -> ControllerResult<BackupInspection> {
        let manager = self.backup_manager()?;
        let destination = destination.unwrap_or_else(|| {
            let stamp = Utc::now().format("%Y%m%d-%H%M%S");
            self.paths
                .backups_dir
                .join(format!("OpenWhisper-{stamp}.owbackup"))
        });
        self.write_backup(manager, include_recordings, |manager, options| {
            manager.create_manual_backup(destination, options)
        })
    }

    fn write_backup<T>(
        &self,
        mut manager: std::sync::MutexGuard<'_, BackupManager>,
        include_recordings: bool,
        create: impl FnOnce(&mut BackupManager, &BackupCreateOptions) -> ow_db::BackupResult<T>,
    ) -> ControllerResult<T> {
        self.scratchpad.flush(None)?;
        let remote_gate = self.remote_host_record_store.gate();
        let _remote_guard = remote_gate
            .pause(Duration::from_secs(10))
            .map_err(|err| ControllerError::Busy(err.0))?;
        let _client_guard = self
            .manual_record_sync
            .pause_for_backup(Duration::from_secs(10))
            .map_err(|err| ControllerError::Busy(err.0))?;

        let settings_path = self.paths.settings_file();
        if !settings_path.exists() {
            let settings = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            save_settings_atomic(&settings_path, &settings)?;
        }
        let mut opts = BackupCreateOptions::new(&self.paths.data_dir);
        opts.include_recordings = include_recordings;
        opts.external = self.external_save_folders(include_recordings);
        opts.database = Some(self.database.clone());
        opts.cancel = Some(Arc::clone(&self.root_cancel_flag));
        opts.identity = AppIdentity::openwhisper();

        let mark_busy = |busy| {
            self.activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .update(|snap| snap.backup_in_progress = busy);
        };
        mark_busy(true);
        let result = create(&mut manager, &opts);
        mark_busy(false);
        let status = UiBackupStatus::read(&manager);
        drop(manager);
        self.emit_ui_event("backup:changed", json!(status));
        Ok(result?)
    }
}
