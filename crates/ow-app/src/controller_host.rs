//! Sharing this computer with others: invites to it, and statistics about what it does for them.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ow_db::host_stats::{HostStatsRepository, HostStatsSummary, HostWorkRow, Names, NewHostStat};
use ow_db::usage::{Activity, UsageSummary};
use ow_remote::ai_host::{AiService, HostAiProvider};
use ow_remote::client::RemoteClient;
use ow_remote::invite::InviteLink;
use ow_remote::invite_server::{HostCard, INVITE_TTL};
use ow_remote::stats::{HostStatsSink, HostWork};
use serde::Serialize;
use serde_json::{Value, json};

use crate::controller::{AppController, ControllerError, ControllerResult};
use crate::phase8_dtos::RemoteStatusSummary;

/// An open invite. Mirrors `RemoteInvite` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteInviteInfo {
    /// The web page that sets another computer up.
    pub page: String,
    /// The same as a link, for a computer that has OpenWhisper.
    pub link: String,
    pub code: String,
    /// `page` as an SVG picture.
    pub qr: String,
    pub expires_at: String,
}

/// What an invite would do, for the user to agree to. Mirrors `RemoteInvitePreview`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteInvitePreview {
    pub host_name: String,
    pub address: String,
    pub fingerprint: String,
    /// The host this computer is paired with now, when accepting would replace it.
    pub replaces: Option<String>,
}

/// Host statistics as the Stats window and Host mode show them. Mirrors `HostStats`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostStatsInfo {
    pub summary: HostStatsSummary,
    pub today: ow_db::host_stats::HostDay,
    /// The latest work, newest first.
    pub recent: Vec<HostWorkRow>,
}

/// Live data for the Hosting tab only. The paired protocol returns the summary alone.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostTelemetry {
    #[serde(flatten)]
    pub session: ow_remote::host::HostSession,
    pub sharing_error: bool,
    pub paired_count: usize,
    pub host_quota_bytes: u64,
    pub usable_free_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<Vec<crate::controller_storage::HostStorage>>,
}

/// Saves what the host does. A failure to count never fails the work.
pub(crate) struct WorkCounter {
    controller: std::sync::Weak<AppController>,
}

impl WorkCounter {
    pub(crate) fn new(controller: &Arc<AppController>) -> Self {
        Self {
            controller: Arc::downgrade(controller),
        }
    }
}

impl HostStatsSink for WorkCounter {
    fn record(&self, work: HostWork) {
        let Some(app) = self.controller.upgrade() else {
            return;
        };
        let saved = app.host_stats().record(&NewHostStat {
            kind: work.kind.to_owned(),
            device_id: work.device_id,
            device_name: work.device_name,
            words: work.words,
            audio_seconds: work.audio_seconds,
            host_seconds: work.host_seconds,
            engine_label: work.engine_label,
            language: work.language,
            success: work.success,
            at: None,
        });
        if let Err(err) = saved {
            tracing::warn!("Could not count host work: {err}");
        }
    }

    fn snapshot(&self, device_id: &str) -> Result<Value, String> {
        let app = self.controller.upgrade().ok_or("The host is closing.")?;
        let hide = app
            .core_settings_snapshot()
            .remote
            .remote_host_hide_stats_names;
        let names = if hide {
            Names::HiddenFrom(device_id)
        } else {
            Names::Real
        };
        app.host_stats()
            .summary(names, &app.paired_names())
            .map_err(|err| err.to_string())
            .and_then(|summary| summary.peer_payload().map_err(|err| err.to_string()))
    }
}

impl AppController {
    #[must_use]
    pub fn desktop_update_status(&self) -> Value {
        self.servers.with_remote_host(|host| {
            host.map_or_else(
                || json!({"running": false, "engine_ready": false}),
                |host| host.desktop_update_status(),
            )
        })
    }

    /// Exclude local recording setup while atomically reserving host and desktop work.
    pub fn prepare_desktop_update(&self) -> Value {
        let busy = || json!({"reason": "RustyWhisper is in use on this computer"});
        let Ok(_runtime) = self.runtime_change.try_lock() else {
            return busy();
        };
        let Ok(_meeting) = self.meetings.speech.starting.try_lock() else {
            return busy();
        };
        let activity = self
            .activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot();
        if self.is_shutting_down()
            || activity.refuse_backup("RustyWhisper").is_some()
            || activity.component_installing
            || activity.walkthrough_job
            || activity.unsaved_walkthrough
            || self.capture_active()
            || self.walkthrough_writing().is_some()
            || self
                .mic_test_stream
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            || self.speech_scheduler().has_active_work()
            || (!self.backup_gate.is_idle() && !self.backup_gate.maintenance_active())
        {
            return busy();
        }
        self.servers.with_remote_host(|host| match host {
            Some(host) => host.prepare_update_with_local_gate(|deadline| {
                self.backup_gate.try_reserve_maintenance(deadline)
            }),
            None => json!({"reason": "Speech sharing is off"}),
        })
    }

    pub fn cancel_desktop_update(&self, token: &str) -> bool {
        self.servers
            .with_remote_host(|host| host.is_some_and(|host| host.cancel_update(token)))
    }

    pub(crate) fn check_desktop_maintenance(&self) -> ControllerResult<()> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "RustyWhisper is shutting down.".into(),
            ));
        }
        if self.backup_gate.maintenance_active() {
            return Err(ControllerError::Busy(
                "RustyWhisper is preparing an update. Try again shortly.".into(),
            ));
        }
        Ok(())
    }

    fn host_stats(&self) -> HostStatsRepository {
        HostStatsRepository::new(self.database.clone())
    }

    /// Paired computers' names now, by ID. They may have been renamed since their work.
    fn paired_names(&self) -> HashMap<String, String> {
        self.core_settings_snapshot()
            .remote
            .remote_host_devices
            .iter()
            .filter_map(|device| {
                let text = |key: &str| device[key].as_str().map(str::to_owned);
                Some((text("id")?, text("name")?))
            })
            .collect()
    }

    /// What this computer did for paired ones.
    pub fn get_host_stats(&self) -> ControllerResult<HostStatsInfo> {
        let stats = self.host_stats();
        let names = self.paired_names();
        let (summary, today) = stats.dashboard(&names)?;
        Ok(HostStatsInfo {
            summary,
            today,
            recent: stats.recent(12, &names)?,
        })
    }

    /// The slower directory walk runs only when the caller needs a storage refresh.
    #[must_use]
    pub fn get_host_telemetry(&self, include_storage: bool) -> HostTelemetry {
        let session = self.servers.with_remote_host(|host| {
            host.map(ow_remote::host::RemoteHostServer::session)
                .unwrap_or_default()
        });
        let remote = self.core_settings_snapshot().remote;
        HostTelemetry {
            sharing_error: remote.remote_host_enabled && !session.sharing_running,
            session,
            paired_count: remote.remote_host_devices.len(),
            host_quota_bytes: u64::from(remote.remote_host_max_storage_gb) << 30,
            usable_free_bytes: self.remote_host_record_store().usable_free_bytes(),
            storage: include_storage.then(|| self.host_storage()),
        }
    }

    pub fn reset_host_stats(&self) -> ControllerResult<HostStatsInfo> {
        self.host_stats().reset()?;
        self.get_host_stats()
    }

    /// What the user did on this computer.
    pub fn get_usage(&self) -> ControllerResult<UsageSummary> {
        let walkthroughs: Vec<_> = self
            .list_walkthroughs()
            .into_iter()
            .filter(|w| w.status == "ready")
            .filter_map(|w| {
                Some((
                    w.id,
                    Activity {
                        kind: "walkthroughs",
                        at: w.created_at.parse().ok()?,
                        seconds: w.duration_sec as f64,
                        words: 0,
                        shots: w.shot_count as u64,
                    },
                ))
            })
            .collect();
        ow_db::usage::count_saved_guides(&self.database, &walkthroughs)?;
        Ok(ow_db::usage::summary(&self.database, &[])?)
    }

    /// Forget this computer's dictation counts. History itself stays.
    pub fn reset_usage(&self) -> ControllerResult<UsageSummary> {
        self.stats_repo.reset()?;
        self.get_usage()
    }

    /// The paired host's statistics, as it chooses to show them.
    pub async fn get_paired_host_stats(&self) -> ControllerResult<HostStatsSummary> {
        let summary = self
            .remote_ai
            .stats()
            .await
            .map_err(|err| ControllerError::Busy(err.to_string()))?;
        serde_json::from_value(summary).map_err(|_| {
            ControllerError::Busy("The host sent statistics this version can't read.".into())
        })
    }

    /// Open an invite, ending any earlier one. Host mode must be on.
    pub async fn open_remote_invite(self: &Arc<Self>) -> ControllerResult<RemoteInviteInfo> {
        let host = self
            .servers
            .remote_host_details()
            .ok_or_else(|| ControllerError::InvalidInput("Turn on sharing first.".to_owned()))?;
        let mut addresses = self.servers.advertised_addresses();
        if addresses.is_empty() {
            addresses.push(Ipv4Addr::LOCALHOST.to_string());
        }
        let first = addresses.remove(0);
        let (code, _) = self
            .servers
            .generate_remote_pair_code(INVITE_TTL)
            .map_err(ControllerError::InvalidInput)?;
        let invite = InviteLink::new(
            &first,
            host.port,
            &host.fingerprint,
            &code,
            &host.name,
            &addresses,
        )
        .map_err(|err| {
            self.servers.revoke_failed_invite(&code);
            ControllerError::InvalidInput(err.to_string())
        })?;
        let settings = self.core_settings_snapshot();
        let port = self
            .servers
            .invite_port(settings.remote.remote_host_invite_port);
        let app = Arc::downgrade(self);
        let card = Arc::new(move || {
            app.upgrade()
                .map_or_else(HostCard::default, |a| a.host_card())
        });
        let page = self
            .servers
            .open_invite(port, card, invite)
            .await
            .map_err(|err| {
                self.servers.revoke_failed_invite(&code);
                ControllerError::Busy(format!("The invite page could not start: {err}"))
            })?;
        // The Settings page may be closed for the whole session. Release
        // the listener even when nobody asks for its status again. A later
        // invite owns its own expiry, which invite_page checks first.
        let owner = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(INVITE_TTL).await;
            if let Some(app) = owner.upgrade() {
                let _ = app.servers.invite_page();
            }
        });
        Ok(self.describe_invite(page))
    }

    /// The open invite, if there is one.
    #[must_use]
    pub fn get_remote_invite(&self) -> Option<RemoteInviteInfo> {
        self.servers
            .invite_page()
            .map(|page| self.describe_invite(page))
    }

    /// End the invite: its page, and the code in it.
    pub fn close_remote_invite(&self) {
        self.servers.close_invite();
    }

    fn describe_invite(
        &self,
        (page, invite, left): (String, InviteLink, Duration),
    ) -> RemoteInviteInfo {
        RemoteInviteInfo {
            qr: ow_remote::qr::svg(&page).unwrap_or_default(),
            page,
            link: invite.link(),
            code: ow_remote::wire::format_sas(&invite.code),
            expires_at: (Utc::now() + left).to_rfc3339(),
        }
    }

    /// What the invite page says this computer does.
    fn host_card(self: &Arc<Self>) -> HostCard {
        let ai = crate::host_ai::DesktopAi::new(self);
        let remote = self.core_settings_snapshot().remote;
        let named = [
            ("Text cleanup and rewrites", AiService::TextCleanup),
            ("Fast judgments", AiService::FastJudgments),
            ("Walkthrough write-ups", AiService::WalkthroughWriteup),
            ("Meeting notes and speakers", AiService::MeetingAi),
            ("Coding-agent answers", AiService::AgentAsk),
        ];
        let mut shares = vec![("Speech recognition".to_owned(), true)];
        shares.extend(
            named
                .into_iter()
                .map(|(label, service)| (label.to_owned(), ai.shares(service))),
        );
        shares.push(("Record storage".to_owned(), remote.remote_host_keep_records));
        HostCard {
            engine: self
                .speech_router
                .local_backend()
                .runtime_info()
                .model_label
                .unwrap_or_default(),
            shares,
        }
    }

    /// Read an invite without acting on it.
    pub fn read_remote_invite(&self, text: &str) -> ControllerResult<RemoteInvitePreview> {
        let invite = read(text)?;
        Ok(RemoteInvitePreview {
            replaces: self.other_host(&invite),
            address: invite.address(),
            fingerprint: ow_remote::wire::short_fingerprint(&invite.fingerprint, 4),
            host_name: invite.name,
        })
    }

    /// Pair with the host an invite names. A different host already paired is only replaced when
    /// `replace` says the user agreed.
    pub async fn accept_remote_invite(
        &self,
        text: &str,
        replace: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        let invite = read(text)?;
        let request_id = {
            let mut attempts = self.pairing_attempts();
            if let Some(name) = self.other_host(&invite).filter(|_| !replace) {
                return Err(ControllerError::InvalidInput(format!(
                    "This computer is paired with {name}. Confirm to replace it."
                )));
            }
            attempts.begin()
        };
        let device = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "RustyWhisper Client".to_owned());
        let (host, paired) = RemoteClient::default()
            .pair_with_invite(&invite, &device)
            .await
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        self.persist_client_pairing(
            &request_id,
            &paired.host_name,
            &ow_remote::wire::format_address(&host, invite.port),
            &paired,
        )?;
        Ok(self.emit_remote_status())
    }

    /// The paired host's name, when it isn't the one in the invite.
    fn other_host(&self, invite: &InviteLink) -> Option<String> {
        replacement_name(&self.core_settings_snapshot(), &invite.fingerprint)
    }
}

/// A locked credential store must not hide the existing pairing or suppress
/// the replacement prompt. Checking an invite needs only the saved identity.
fn replacement_name(settings: &ow_core::AppSettings, fingerprint: &str) -> Option<String> {
    if settings
        .paired_fingerprint()?
        .eq_ignore_ascii_case(fingerprint)
    {
        return None;
    }
    let saved = settings.remote.remote_engine_client.as_ref()?;
    Some(ow_remote::pairing::saved_host_name(saved).unwrap_or_else(|| "another computer".into()))
}

fn read(text: &str) -> ControllerResult<InviteLink> {
    InviteLink::parse(text).map_err(|err| ControllerError::InvalidInput(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_replacement_uses_saved_identity_even_without_a_credential() {
        let mut settings = ow_core::AppSettings::default();
        let fingerprint = "ab".repeat(32);
        assert_eq!(replacement_name(&settings, &fingerprint), None);
        settings.remote.remote_engine_client = Some(
            [
                ("host_name".to_owned(), Value::from("Studio")),
                ("host".to_owned(), Value::from("192.0.2.8")),
                (
                    "fingerprint".to_owned(),
                    Value::from(fingerprint.to_uppercase()),
                ),
            ]
            .into(),
        );
        assert_eq!(replacement_name(&settings, &fingerprint), None);
        assert_eq!(
            replacement_name(&settings, &"cd".repeat(32)).as_deref(),
            Some("Studio")
        );
        let saved = settings.remote.remote_engine_client.as_mut().unwrap();
        saved.insert("host_name".to_owned(), Value::from(""));
        assert_eq!(
            replacement_name(&settings, &"cd".repeat(32)).as_deref(),
            Some("192.0.2.8")
        );
    }
}
