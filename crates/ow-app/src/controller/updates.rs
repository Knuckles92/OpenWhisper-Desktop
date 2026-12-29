//! Checking for, downloading and installing updates.

use super::*;

use crate::bootstrap::save_settings_atomic;
use chrono::Utc;
use ow_platform::components::{HttpTransfer, ReqwestHttpTransfer, sha256_file_cancelable};
use ow_platform::updater::{
    DEFAULT_APP_ID, JournalContext, parse_strict_version, prepare_transaction,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tracing::{info, warn};
use uuid::Uuid;

/// The update schedule and the helper that installs a download.
pub(crate) struct Updates {
    pub(super) schedule: UpdateSchedule,
    pub(crate) launcher: RwLock<Option<UpdaterHelperLauncher>>,
}

impl AppController {
    fn update_feed() -> FeedConfig {
        let override_env = std::env::var(UPDATE_FEED_URL_ENV).ok();
        FeedConfig::resolve(UpdateSource::None, override_env.as_deref())
    }

    pub(super) fn start_update_schedule(self: &Arc<Self>) {
        let settings = Arc::clone(&self.settings);
        let weak = Arc::downgrade(self);
        if let Err(err) = self.updates.schedule.start(
            &Self::update_feed(),
            move || {
                settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .updates
                    .clone()
            },
            move || {
                let Some(ctrl) = weak.upgrade().filter(|ctrl| !ctrl.is_shutting_down()) else {
                    return;
                };
                match ctrl.run_update_check() {
                    Ok(result) => ctrl.event_emitter.emit("updates:checked", json!(result)),
                    Err(err) => {
                        warn!("Automatic update check failed: {err}");
                        ctrl.event_emitter.emit("updates:failed", Value::Null);
                    }
                }
            },
        ) {
            warn!("Could not schedule update checks: {err}");
        }
    }

    /// The explicit Check now action always runs, even with automatic checks off.
    pub fn check_for_updates(&self) -> ControllerResult<UpdateCheckOutcome> {
        let result = self.run_update_check();
        self.updates.schedule.manual_check_finished();
        result
    }

    fn run_update_check(&self) -> ControllerResult<UpdateCheckOutcome> {
        let current_version = AppInfo::current().version;
        let beta_channel = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .updates
            .update_beta_track_enabled;
        let track = if beta_channel {
            ReleaseTrack::Beta
        } else {
            ReleaseTrack::Stable
        };
        let channel = match track {
            ReleaseTrack::Stable => "stable",
            ReleaseTrack::Beta => "beta",
        };
        let config = Self::update_feed();
        if !config.has_source() {
            return Ok(UpdateCheckOutcome {
                current_version: current_version.clone(),
                latest_version: current_version,
                update_available: false,
                channel: channel.to_owned(),
                source_configured: false,
                release_notes: "No release update feed configured for this build.".to_owned(),
                checked_at: Utc::now().to_rfc3339(),
                download_url: None,
                sha256: None,
                staged_components: Vec::new(),
            });
        }

        let result = ReqwestFeedClient::new().and_then(|http| {
            let mut client = ReleaseFeedClient::new(&http, config);
            let now_unix_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            client.fetch_latest(track, now_unix_s)
        });
        let checked_at = Utc::now();
        if !self.is_shutting_down() {
            // Keep the live schedule even on a read-only profile. Do not hold the
            // settings lock during HTTP or replace edits made while it was pending.
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            record_check(&mut guard.updates, beta_channel, result.is_ok(), checked_at);
            if self.persist_settings
                && let Err(err) = save_settings_atomic(&self.paths.settings_file(), &guard)
            {
                warn!("Could not save update check time: {err}");
            }
        }
        let release = result?;
        let update_available = is_newer_version(&release.version, &current_version);
        let release_notes = if !release.notes.trim().is_empty() {
            release.notes.clone()
        } else if update_available {
            format!("OpenWhisper {} is available.", release.version)
        } else {
            format!("OpenWhisper {current_version} is up to date.")
        };
        let (download_url, sha256) = release
            .archive_asset
            .as_ref()
            .or(release.setup_asset.as_ref())
            .map(|a| (Some(a.download_url.clone()), a.sha256.clone()))
            .unwrap_or((None, None));

        Ok(UpdateCheckOutcome {
            current_version,
            latest_version: release.version,
            update_available,
            channel: channel.to_owned(),
            source_configured: true,
            release_notes,
            checked_at: checked_at.to_rfc3339(),
            download_url,
            sha256,
            staged_components: self
                .list_components()
                .into_iter()
                .filter(|c| c.restart_required)
                .map(|c| StagedComponentInfo {
                    id: c.id,
                    name: c.name,
                    version: c.version,
                    requires_restart: c.restart_required,
                })
                .collect(),
        })
    }

    /// Download a verified update archive, run `ow_platform::updater::prepare_transaction` (extract,
    /// verify manifest, snapshot data, write journal), and launch the updater helper cleanly.
    pub fn download_and_apply_update(
        &self,
        download_url: String,
        expected_sha256: String,
        target_version: String,
    ) -> DownloadAndApplyUpdateResult {
        let url = download_url.trim().to_owned();
        let sha = expected_sha256.trim().to_ascii_lowercase();
        let ver = target_version.trim().to_owned();

        if !url.starts_with("https://")
            && !url.starts_with("http://127.0.0.1")
            && !url.starts_with("http://localhost")
        {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: "Update download URL must use HTTPS (or loopback feed).".to_owned(),
            };
        }
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: "Expected SHA-256 checksum must be a 64-character hex digest.".to_owned(),
            };
        }
        if parse_strict_version(&ver).is_none() {
            return DownloadAndApplyUpdateResult {
                started: false,
                transaction_id: None,
                message: format!("Invalid target version: {ver}"),
            };
        }

        let tx_id = format!("upd-{}", Uuid::new_v4().simple());
        let tx_id_bg = tx_id.clone();
        let data_dir = self.paths.data_dir.clone();
        let cancel = self.root_platform_cancel.clone();
        let emitter = Arc::clone(&self.event_emitter);
        let from_version = ow_core::AppInfo::current().version;
        let custom_launcher = self
            .updates
            .launcher
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        if custom_launcher.is_none() {
            let eligible = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_owned))
                .is_some_and(|dir| {
                    ow_platform::updater::probe_install(
                        &ow_platform::updater::WindowsRegistryReader,
                        DEFAULT_APP_ID,
                        dir,
                    )
                    .eligible_for_native_update()
                });
            if !eligible {
                return DownloadAndApplyUpdateResult {
                    started: false,
                    transaction_id: None,
                    message: "Use the installer or your package manager to update this copy."
                        .into(),
                };
            }
        }

        emitter.emit(
            "download:progress",
            json!({
                "id": "app-update",
                "bytesDownloaded": 0u64,
                "totalBytes": 0u64,
                "percent": 0u8,
                "status": "downloading",
                "message": format!("Downloading OpenWhisper {ver}…"),
            }),
        );

        let ver_bg = ver.clone();
        let _ = std::thread::Builder::new()
            .name(format!("ow-upd-{tx_id_bg}"))
            .spawn(move || {
                let transfer = match ReqwestHttpTransfer::new() {
                    Ok(t) => t,
                    Err(err) => {
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": 0u64,
                                "totalBytes": 0u64,
                                "percent": 0u8,
                                "status": "error",
                                "message": format!("Update downloader error: {err}"),
                            }),
                        );
                        return;
                    }
                };
                let updates_dir = data_dir.join("updates");
                let _ = fs::create_dir_all(&updates_dir);
                let archive_path = updates_dir.join(format!("OpenWhisper-{ver_bg}.zip"));
                let part_path = updates_dir.join(format!("OpenWhisper-{ver_bg}.zip.part"));

                let dl_res: Result<(), String> = (|| {
                    let mut resp = transfer
                        .get_range(&url, None)
                        .map_err(|e| e.to_string())?;
                    if !(200..300).contains(&resp.status) {
                        return Err(format!("HTTP status {}", resp.status));
                    }
                    let total = resp.content_length.unwrap_or(0);
                    let mut file = fs::File::create(&part_path).map_err(|e| e.to_string())?;
                    let mut buf = [0u8; 65_536];
                    let mut downloaded = 0u64;
                    loop {
                        if cancel.is_canceled() {
                            drop(file);
                            let _ = fs::remove_file(&part_path);
                            return Err("Download canceled.".to_owned());
                        }
                        let n = std::io::Read::read(&mut resp.body, &mut buf)
                            .map_err(|e| e.to_string())?;
                        if n == 0 {
                            break;
                        }
                        std::io::Write::write_all(&mut file, &buf[..n])
                            .map_err(|e| e.to_string())?;
                        downloaded = downloaded.saturating_add(n as u64);
                        let pct = if total > 0 {
                            ((downloaded as f64 / total as f64) * 100.0)
                                .round()
                                .clamp(0.0, 100.0) as u8
                        } else {
                            0
                        };
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": downloaded,
                                "totalBytes": total,
                                "percent": pct,
                                "status": "downloading",
                                "message": format!("downloading OpenWhisper {ver_bg} ({pct}%)"),
                            }),
                        );
                    }
                    drop(file);

                    emitter.emit(
                        "download:progress",
                        json!({
                            "id": "app-update",
                            "bytesDownloaded": downloaded,
                            "totalBytes": total.max(downloaded),
                            "percent": 100u8,
                            "status": "verifying",
                            "message": format!("verifying OpenWhisper {ver_bg}…"),
                        }),
                    );
                    let actual_sha =
                        sha256_file_cancelable(&part_path, &cancel).map_err(|e| e.to_string())?;
                    if actual_sha != sha {
                        let _ = fs::remove_file(&part_path);
                        return Err(format!(
                            "SHA-256 mismatch: expected {sha}, got {actual_sha}"
                        ));
                    }
                    fs::rename(&part_path, &archive_path).map_err(|e| e.to_string())?;
                    Ok(())
                })();

                match dl_res {
                    Ok(_) => {
                        let install_dir = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(Path::to_path_buf))
                            .unwrap_or_else(|| data_dir.clone());
                        // Unify `app_id` with `bootstrap.rs` via `ow_platform::updater::DEFAULT_APP_ID`.
                        let ctx = JournalContext {
                            data_root: data_dir.clone(),
                            install_dir: install_dir.clone(),
                            app_id: DEFAULT_APP_ID.to_owned(),
                        };
                        let journal = match prepare_transaction(
                            &ctx,
                            &tx_id_bg,
                            &archive_path,
                            &from_version,
                            &ver_bg,
                            std::process::id(),
                            &cancel,
                        ) {
                            Ok(j) => j,
                            Err(err) => {
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 0u64,
                                        "totalBytes": 0u64,
                                        "percent": 0u8,
                                        "status": "error",
                                        "message": format!("Failed to prepare update transaction: {err}"),
                                    }),
                                );
                                return;
                            }
                        };

                        let launch_note = match ctx.paths(&tx_id_bg) {
                            Ok(paths) => {
                                if let Some(ref launcher) = custom_launcher {
                                    launcher(&paths, &journal)
                                } else {
                                    ow_platform::updater::launch_prepared_helper(&paths, &tx_id_bg)
                                        .map(|()| "Quit OpenWhisper within 30 seconds to finish installing the update.".to_owned())
                                        .map_err(|err| err.to_string())
                                }
                            }
                            Err(err) => Err(err.to_string()),
                        };

                        match launch_note {
                            Ok(detail_msg) => {
                                info!(
                                    transaction_id = %tx_id_bg,
                                    version = %ver_bg,
                                    detail = %detail_msg,
                                    "Prepared verified update transaction and launched helper"
                                );
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 100u64,
                                        "totalBytes": 100u64,
                                        "percent": 100u8,
                                        "status": "applying",
                                        "message": format!(
                                            "OpenWhisper {ver_bg} is ready. {detail_msg}"
                                        ),
                                    }),
                                );
                            }
                            Err(err) => {
                                info!(
                                    transaction_id = %tx_id_bg,
                                    version = %ver_bg,
                                    helper_error = %err,
                                    "Update verified but helper failed to start"
                                );
                                emitter.emit(
                                    "download:progress",
                                    json!({
                                        "id": "app-update",
                                        "bytesDownloaded": 100u64,
                                        "totalBytes": 100u64,
                                        "percent": 100u8,
                                        "status": "error",
                                        "message": format!(
                                            "Could not start the updater for OpenWhisper {ver_bg}. {err}"
                                        ),
                                    }),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": "app-update",
                                "bytesDownloaded": 0u64,
                                "totalBytes": 0u64,
                                "percent": 0u8,
                                "status": "error",
                                "message": format!("Update download failed: {err}"),
                            }),
                        );
                    }
                }
            });

        DownloadAndApplyUpdateResult {
            started: true,
            transaction_id: Some(tx_id),
            message: format!("Started verified download for OpenWhisper {ver}."),
        }
    }
}
