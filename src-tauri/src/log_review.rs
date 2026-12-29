//! Native bindings for the main window's local log review.
use crate::{controller::AppController, logging};
use ow_platform::logs::{
    KnownNames, LogFilter, LogReview, Preview, ReviewOptions, ReviewStore, save_review,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::State;

#[derive(Default)]
pub struct LogDialogs {
    store: Mutex<ReviewStore>,
    saved: Mutex<Option<PathBuf>>,
}

impl LogDialogs {
    fn store(&self) -> std::sync::MutexGuard<'_, ReviewStore> {
        self.store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[tauri::command]
pub async fn begin_log_review(
    ctrl: State<'_, Arc<AppController>>,
    dialogs: State<'_, Arc<LogDialogs>>,
    filter: LogFilter,
    include_crash: bool,
) -> Result<Preview, String> {
    let ctrl = Arc::clone(ctrl.inner());
    let dialogs = Arc::clone(dialogs.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let names = KnownNames::from_settings(
            &ctrl.core_settings_snapshot(),
            ow_remote::wire::local_hostname(),
        );
        let review = LogReview::open(
            &logging::log_file(ctrl.paths()),
            &filter,
            include_crash,
            names,
        )?;
        Ok(dialogs.store().begin(review))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn update_log_review(
    dialogs: State<'_, Arc<LogDialogs>>,
    id: u64,
    options: ReviewOptions,
) -> Result<Preview, String> {
    let dialogs = Arc::clone(dialogs.inner());
    tauri::async_runtime::spawn_blocking(move || dialogs.store().update(id, options))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ReviewAction {
    Copy,
    Save,
    Close,
}

#[tauri::command]
pub async fn finish_log_review(
    ctrl: State<'_, Arc<AppController>>,
    dialogs: State<'_, Arc<LogDialogs>>,
    id: u64,
    action: ReviewAction,
) -> Result<Option<String>, String> {
    let ctrl = Arc::clone(ctrl.inner());
    let dialogs = Arc::clone(dialogs.inner());
    tauri::async_runtime::spawn_blocking(move || {
        match action {
            ReviewAction::Close => dialogs.store().close(id),
            ReviewAction::Copy => {
                let (_, bytes) = dialogs.store().reviewed(id)?;
                ctrl.copy_reviewed_log(&bytes)?;
            }
            ReviewAction::Save => {
                let (name, bytes) = dialogs.store().reviewed(id)?;
                // Do not hold the review lock across an OS dialog.
                if let Some(path) = ctrl.file_picker.pick_log_destination(&name)? {
                    save_review(&logging::log_file(ctrl.paths()), &path, &bytes)?;
                    dialogs.store().close(id);
                    let file = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    *dialogs
                        .saved
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
                    return Ok(Some(file));
                }
            }
        }
        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn reveal_log_export(dialogs: State<'_, Arc<LogDialogs>>) -> Result<(), String> {
    let file = dialogs
        .saved
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .ok_or("No log has been saved yet.")?;
    logging::reveal(&file)
}
