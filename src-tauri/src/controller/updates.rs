//! Checking for, downloading and installing updates.

use super::*;

use chrono::Utc;
use ow_platform::updater::{DEFAULT_APP_ID, JournalContext};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// Where installed copies look for new versions. A build for another repository
/// can set `OPENWHISPER_RUST_UPDATE_REPO` to its `owner/name`. Debug builds have
/// no default, so development and tests never contact GitHub.
const UPDATE_REPO: Option<&str> = match option_env!("OPENWHISPER_RUST_UPDATE_REPO") {
    Some(repo) => Some(repo),
    None if cfg!(debug_assertions) => None,
    None => Some("Knuckles92/OpenWhisper-Desktop"),
};

/// The update schedule and the helper that installs a download.
pub(crate) struct Updates {
    pub(super) schedule: UpdateSchedule,
    pub(crate) delivery: Arc<ow_platform::updater::delivery::Delivery>,
    pub(crate) launcher: RwLock<Option<UpdaterHelperLauncher>>,
}

impl AppController {
    fn update_feed(&self) -> FeedConfig {
        let override_env = std::env::var(UPDATE_FEED_URL_ENV).ok();
        let source = UPDATE_REPO
            .filter(|s| {
                s.split_once('/').is_some_and(|(owner, repo)| {
                    [owner, repo].iter().all(|part| {
                        !part.is_empty()
                            && *part != "."
                            && *part != ".."
                            && part.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
                            })
                    })
                })
            })
            .map_or(UpdateSource::None, |repo| UpdateSource::GitHub {
                repo: repo.to_owned(),
            });
        let mut config = FeedConfig::resolve(source, override_env.as_deref());
        if self.client_only() {
            config.edition = ow_platform::edition::Edition::Client;
        }
        config
    }

    /// Never open a URL supplied by feed response text or a renderer.
    pub fn update_release_page(&self) -> Option<String> {
        let config = self.update_feed();
        match config.source {
            UpdateSource::GitHub { repo } if config.loopback_override.is_none() => {
                Some(format!("https://github.com/{repo}/releases"))
            }
            _ => None,
        }
    }

    pub(super) fn start_update_schedule(self: &Arc<Self>) {
        let settings = Arc::clone(&self.settings);
        let weak = Arc::downgrade(self);
        if let Err(err) = self.updates.schedule.start(
            &self.update_feed(),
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
        let config = self.update_feed();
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
                package_kind: None,
                setup_fallback: None,
                staged_components: Vec::new(),
            });
        }

        let mut cooldown = self.core_settings_snapshot().updates.update_api_retry_at;
        let result = ReqwestFeedClient::new().and_then(|http| {
            let mut client = ReleaseFeedClient::new(&http, config);
            client.restore_cooldown(cooldown.as_ref());
            let now_unix_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let result = client.fetch_latest(track, now_unix_s);
            cooldown = client.persisted_cooldown();
            result
        });
        let checked_at = Utc::now();
        // An empty channel is a completed check, so it does not retry early.
        let nothing_published = matches!(
            result,
            Err(ow_platform::error::PlatformError::NoPublishedRelease)
        );
        let checked = result.is_ok() || nothing_published;
        if !self.is_shutting_down() {
            // Keep the live schedule even on a read-only profile. Do not hold the
            // settings lock during HTTP or replace edits made while it was pending.
            let mut guard = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            record_check(&mut guard.updates, beta_channel, checked, checked_at);
            guard.updates.update_api_retry_at = cooldown;
            if self.persist_settings
                && let Err(err) = save_settings_atomic(&self.paths.settings_file(), &guard)
            {
                warn!("Could not save update check time: {err}");
            }
        }
        if nothing_published {
            return Ok(UpdateCheckOutcome {
                latest_version: current_version.clone(),
                current_version,
                update_available: false,
                channel: channel.to_owned(),
                source_configured: true,
                release_notes: if beta_channel {
                    "No release has been published yet."
                } else {
                    "No stable release has been published yet. Turn on Get beta updates to receive test releases."
                }
                .to_owned(),
                checked_at: checked_at.to_rfc3339(),
                download_url: None,
                sha256: None,
                package_kind: None,
                setup_fallback: None,
                staged_components: Vec::new(),
            });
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
        use ow_platform::updater::delivery::{InstallTarget, installed_target, packages};
        let target = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(installed_target))
            .unwrap_or(InstallTarget::Manual);
        let offers = packages(&release, &current_version, track, target);
        let download_url = offers.first().map(|p| p.asset.download_url.clone());
        let sha256 = offers.first().and_then(|p| p.asset.sha256.clone());
        let package_kind = offers.first().map(|p| p.kind);
        let setup_fallback = offers.get(1).and_then(|p| {
            Some(crate::phase8_dtos::UpdateSetupFallback {
                download_url: p.asset.download_url.clone(),
                sha256: p.asset.sha256.clone()?,
            })
        });
        if self
            .core_settings_snapshot()
            .updates
            .update_beta_track_enabled
            == beta_channel
        {
            self.updates.delivery.offer(offers);
        }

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
            package_kind,
            setup_fallback,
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

    /// Resolve only an offer from the current channel's most recent release check.
    pub fn download_and_apply_update(
        &self,
        download_url: String,
        expected_sha256: String,
        target_version: String,
    ) -> DownloadAndApplyUpdateResult {
        use ow_platform::updater::delivery::{
            InstallRequest, InstallTarget, Package, PackageKind, installed_target,
        };
        use ow_platform::updater::{
            ReleaseAsset, ReleaseTrack, is_loopback_feed_url, is_newer_version,
        };
        let refused = |message: &str| DownloadAndApplyUpdateResult {
            started: false,
            transaction_id: None,
            message: message.into(),
        };
        let current = ow_core::AppInfo::current().version;
        if self.is_shutting_down() || !self.busy_reasons().is_empty() {
            return refused("Finish active work and save your edits before updating OpenWhisper.");
        }
        let sha = expected_sha256.trim().to_ascii_lowercase();
        if sha.len() != 64
            || !sha.bytes().all(|b| b.is_ascii_hexdigit())
            || !is_newer_version(&target_version, &current)
        {
            return refused("Check for a verified newer version before downloading.");
        }
        let track = if self
            .core_settings_snapshot()
            .updates
            .update_beta_track_enabled
        {
            ReleaseTrack::Beta
        } else {
            ReleaseTrack::Stable
        };
        let Some(install_dir) = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_owned))
        else {
            return refused("Could not determine the installed application folder.");
        };
        let launcher = self
            .updates
            .launcher
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let package = if launcher.is_some() && is_loopback_feed_url(&download_url) {
            // A test harness with an injected launcher can verify a synthetic ZIP.
            // This branch cannot launch an operating-system installer.
            Package {
                asset: ReleaseAsset {
                    name: "fixture.zip".into(),
                    download_url,
                    size_bytes: 0,
                    sha256: Some(sha),
                    api_url: None,
                },
                kind: PackageKind::Archive,
                version: target_version.clone(),
                track,
            }
        } else {
            let Some(package) =
                self.updates
                    .delivery
                    .selected(track, &download_url, &sha, &target_version)
            else {
                return refused(
                    "This package was not offered by the current release. Check for updates again.",
                );
            };
            let valid = matches!(
                (installed_target(&install_dir), package.kind),
                (
                    InstallTarget::NativeWindows,
                    PackageKind::Archive | PackageKind::Setup
                ) | (InstallTarget::WindowsSetup, PackageKind::Setup)
                    | (InstallTarget::AppleSilicon, PackageKind::DiskImage)
            );
            if !valid {
                return refused("The installation changed. Check for updates again.");
            }
            package
        };
        let id = format!("upd-{}", Uuid::new_v4().simple());
        let emitter = Arc::clone(&self.event_emitter);
        let request = InstallRequest {
            id: id.clone(),
            package,
            old_version: current,
            launcher,
            context: JournalContext {
                data_root: self.paths.data_dir.clone(),
                install_dir,
                app_id: DEFAULT_APP_ID.into(),
            },
            emit: Arc::new(move |progress| emitter.emit("download:progress", json!(progress))),
        };
        match self.updates.delivery.start(request) {
            Ok(()) => DownloadAndApplyUpdateResult {
                started: true,
                transaction_id: Some(id),
                message: format!("Downloading OpenWhisper {target_version}…"),
            },
            Err(error) => refused(&error),
        }
    }

    pub fn cancel_app_update(&self, transaction_id: &str) -> bool {
        self.updates.delivery.stop(Some(transaction_id))
    }

    pub fn app_update_progress(&self) -> Option<ow_platform::updater::delivery::UpdateProgress> {
        self.updates.delivery.progress()
    }

    /// Read a credential only for the saved speech destination in this snapshot.
    pub(crate) fn speech_credential(
        &self,
        ep: &ow_core::speech_endpoints::SpeechEndpoint,
    ) -> Option<String> {
        if ep.api_key_env.is_empty() {
            return None;
        }
        if ep.configurable {
            let account = ow_core::speech_endpoints::credential_account(ep)?;
            return self
                .credential_store
                .get(AppIdentity::openwhisper().credential_service, &account)
                .ok()
                .flatten()
                .filter(|key| !key.trim().is_empty())
                .or_else(|| crate::controller::speech_environment_key(&ep.api_key_env));
        }
        let owner = if ep.id == "gemini" { "google" } else { &ep.id };
        self.resolve_provider_api_key(owner, Some(&ep.api_key_env))
    }

    pub fn list_speech_server_models(&self, id: &str) -> Result<Vec<String>, String> {
        use ow_engine::cloud::{ReqwestCloudTransport, list_server_models};
        let s = self.core_settings_snapshot();
        let (ep, _) = ow_core::speech_endpoints::current(
            &s.speech,
            &chrono::Utc::now().date_naive().to_string(),
        );
        if !ep.configurable || ep.id != id || s.speech.api_transcription_endpoint != id {
            return Err("Apply these speech server settings before listing models.".into());
        }
        let key = self.speech_credential(&ep);
        let transport = ReqwestCloudTransport::new().map_err(|err| err.to_string())?;
        list_server_models(&ep, key.as_deref(), &transport)
    }
}
