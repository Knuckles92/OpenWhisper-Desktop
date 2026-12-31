//! Paired computers: pairing, sharing, sessions and record transfer.

use super::*;

use crate::bootstrap::save_settings_atomic;
use chrono::Utc;
use ow_core::{AppIdentity, AppSettings};
use ow_db::backup::GateActivity;
use ow_db::{HistoryFilter, MeetingFilter};
use ow_remote::client::{RemoteClient, RemoteConnection};
use ow_remote::discovery::is_tailscale_address;
use ow_remote::history::{
    PEER_HISTORY_MAX_DICTATIONS, PeerHistoryDictation, PeerHistoryMeetingMeta, PeerHistorySource,
};
use ow_remote::pairing::{ClientPairing, clean_pairing_code, profile_credential, saved_address};
use ow_remote::wire::{
    DEFAULT_PORT as REMOTE_DEFAULT_PORT, format_address, format_sas, parse_address,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

/// Short-lived access to a paired computer's history and MCP tools.
pub(crate) struct PeerSessions {
    pub(crate) history_source: Arc<InMemoryHistorySource>,
    pub(crate) history: Arc<PeerHistorySessionStore>,
    pub(crate) history_expiry: Mutex<Option<Instant>>,
    pub(crate) mcp: Arc<PeerMcpSessionManager>,
    pub(crate) mcp_expiry: Mutex<Option<Instant>>,
}

pub(crate) fn lan_interfaces() -> Vec<ow_remote::LanInterface> {
    ow_platform::network::ipv4_interfaces()
        .into_iter()
        .map(|i| ow_remote::LanInterface {
            name: i.name,
            description: i.description,
            address: i.address.to_string(),
            prefix: i.prefix,
            if_type: i.if_type,
            point_to_point: i.point_to_point,
        })
        .collect()
}

fn paired_in(settings: &AppSettings) -> Vec<ow_remote::PairedDevice> {
    settings
        .remote
        .remote_host_devices
        .iter()
        .filter_map(|device| serde_json::from_value(device.clone()).ok())
        .collect()
}

impl AppController {
    /// Search on the desktop's actual LAN interfaces and Tailscale in parallel.
    pub async fn scan_remote_hosts(&self, sweep: bool) -> Vec<UiRemoteDiscoveredHost> {
        let own = self.servers.remote_host_info().map(|(_, fp, _, _)| fp);
        let interfaces = tokio::task::spawn_blocking(lan_interfaces)
            .await
            .unwrap_or_default();
        ow_remote::nearby::scan(&self.servers.tailnet, &interfaces, sweep, own.as_deref()).await
    }

    /// Full `RemoteStatusInfo` snapshot matching `ui/src/lib/ipc.ts` 1:1.
    #[must_use]
    pub fn get_remote_status(&self) -> RemoteStatusSummary {
        let pending_pairing_save = self
            .pairing_saves
            .try_lock()
            .ok()
            .and_then(|save| save.summary());
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let host_info = self.servers.remote_host_info();
        let (host_mode_enabled, host_bind_port, host_fingerprint) = match host_info {
            Some((port, fp, _, _)) => (true, port, Some(fp)),
            None => (
                false,
                if settings.remote.remote_host_port == 0 {
                    REMOTE_DEFAULT_PORT
                } else {
                    settings.remote.remote_host_port
                },
                None,
            ),
        };

        let (active_pairing_code, active_pairing_code_expires_at) = self
            .servers
            .active_pair_code()
            .map_or((None, None), |(c, e)| (Some(c), Some(e)));
        let pending_approval = self.servers.pending_remote_approval();
        let connected_clients = self.servers.remote_connected_clients().unwrap_or_else(|| {
            paired_in(&settings)
                .into_iter()
                .map(|device| crate::servers::paired_client(device, false))
                .collect()
        });

        let paired_host_name = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(ow_remote::pairing::saved_host_name);
        let paired_host_address = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(saved_address);
        let saved_endpoint = paired_host_address
            .as_deref()
            .and_then(|addr| parse_address(addr, REMOTE_DEFAULT_PORT).ok());
        let via_tailscale = settings
            .remote
            .remote_engine_client
            .as_ref()
            .and_then(|m| m.get("via_tailscale"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                saved_endpoint
                    .as_ref()
                    .is_some_and(|(ip, _)| is_tailscale_address(ip))
            });
        let tailscale_fallback = saved_endpoint.as_ref().and_then(|(host, port)| {
            if is_tailscale_address(host) {
                return None;
            }
            let saved = settings.remote.remote_engine_client.as_ref()?;
            let address = saved
                .get("alternates")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|ip| is_tailscale_address(ip))?;
            Some(format_address(address, *port))
        });
        let remote = self.speech_router.remote_backend();
        let link = remote.link_status();
        let connected = paired_host_name.is_some() && link.state == "connected";
        let via_tailscale = if connected {
            link.route == "Tailscale"
        } else {
            via_tailscale
        };

        // Enforce custom history grant expiry if configured.
        let hist_custom_rem = {
            let mut exp = self
                .peers
                .history_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *exp {
                Some(deadline) if Instant::now() >= deadline => {
                    *exp = None;
                    self.peers.history.close_session();
                    None
                }
                Some(deadline) => Some(deadline.saturating_duration_since(Instant::now())),
                None => None,
            }
        };

        let history_grant = match self.peers.history.active_session() {
            Some(sess) => {
                let rem = hist_custom_rem.unwrap_or(sess.remaining);
                let expires_at =
                    (Utc::now() + chrono::Duration::seconds(rem.as_secs() as i64)).to_rfc3339();
                RemoteSessionGrant {
                    active: true,
                    expires_at: Some(expires_at),
                    read_only: true,
                    peer_id: Some(sess.device_id),
                }
            }
            None => RemoteSessionGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
            },
        };

        // Enforce custom MCP grant expiry if configured.
        let mcp_custom_rem = {
            let mut exp = self
                .peers
                .mcp_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *exp {
                Some(deadline) if Instant::now() >= deadline => {
                    *exp = None;
                    self.peers.mcp.revoke();
                    None
                }
                Some(deadline) => Some(deadline.saturating_duration_since(Instant::now())),
                None => None,
            }
        };

        let mcp_port = self
            .peers
            .mcp
            .local_status()
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
            .unwrap_or(8768);

        let mcp_grant = match self.peers.mcp.active_grant() {
            Some(g) => {
                let rem = mcp_custom_rem.unwrap_or(g.remaining);
                let expires_at =
                    (Utc::now() + chrono::Duration::seconds(rem.as_secs() as i64)).to_rfc3339();
                RemoteMcpGrant {
                    active: true,
                    expires_at: Some(expires_at),
                    read_only: true,
                    peer_id: Some(g.device_id),
                    port: mcp_port,
                    host_token: if host_mode_enabled {
                        self.peers.mcp.local_token()
                    } else {
                        None
                    },
                }
            }
            None => RemoteMcpGrant {
                active: false,
                expires_at: None,
                read_only: true,
                peer_id: None,
                port: mcp_port,
                host_token: None,
            },
        };

        RemoteStatusSummary {
            pending_pairing_save,
            paired_host_name,
            paired_host_address,
            paired_fingerprint: settings.paired_fingerprint().map(str::to_owned),
            paired_scope: ow_remote::pairing::load_client_pairing(
                &json!({"remote_engine_client":settings.remote.remote_engine_client}),
            )
            .as_ref()
            .map(ow_remote::record_browser::pairing_scope),
            tailscale_fallback,
            link_engine: link.engine_label,
            link_device: link.device,
            link_compute_type: link.compute_type,
            link_gpu_name: link.gpu_name,
            link_gpu_memory_mib: link.gpu_memory_mib,
            connected,
            link_latency_ms: link
                .latency_ms
                .map(|ms| if ms < 1.0 { 0 } else { ms.round() as u64 }),
            link_beat: link.beat,
            link_activity: remote.timing_mark().activity(),
            retry_after_ms: remote.retry_after().map(|delay| delay.as_millis() as u64),
            reconnecting: remote.reconnecting(),
            via_tailscale,
            host_mode_enabled,
            shared_engine: if host_mode_enabled {
                let info = self.speech_router.local_backend().runtime_info();
                info.model_label
                    .or(info.model_key)
                    .filter(|_| info.state == ow_engine::backend::ReadyState::Ready)
                    .map(|label| match info.active_device {
                        Some(device) => {
                            format!("{label} on {}", device.label().to_ascii_uppercase())
                        }
                        None => label,
                    })
            } else {
                None
            },
            host_bind_port,
            host_fingerprint,
            active_pairing_code,
            active_pairing_code_expires_at,
            pending_approval,
            connected_clients,
            history_grant,
            mcp_grant,
        }
    }

    pub(crate) fn emit_remote_status(&self) -> RemoteStatusSummary {
        let status = self.get_remote_status();
        self.event_emitter.emit(
            "remote:status_changed",
            serde_json::to_value(&status).unwrap_or(Value::Null),
        );
        status
    }

    pub(crate) fn persist_client_pairing(
        &self,
        request_id: &str,
        host_name: &str,
        address: &str,
        result: &ow_remote::PairResult,
    ) -> ControllerResult<()> {
        let (host, port) = parse_address(address, REMOTE_DEFAULT_PORT)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let mut pairing = result.clone().into_client_pairing(host, port);
        pairing.host_name = host_name.to_owned();
        self.save_approved_pairing(request_id, pairing, result.token.clone())
    }

    pub(crate) fn load_active_remote_pairing_and_token(&self) -> Option<(ClientPairing, String)> {
        crate::remote_ai::pairing_of(self)()
    }

    /// Initiate remote pairing via 6-digit code (completes immediately) or real TLS SAS approval
    /// (`ow_remote::client::RemoteClient::request_pairing`).
    pub async fn request_remote_pair(
        &self,
        address: String,
        host_name: Option<String>,
        pair_code: Option<String>,
        via_tailscale: Option<bool>,
    ) -> ControllerResult<RemotePairChallenge> {
        let clean_addr = address.trim().to_owned();
        if clean_addr.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Host address cannot be empty.".to_owned(),
            ));
        }
        let (host, port) = parse_address(&clean_addr, REMOTE_DEFAULT_PORT)
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let client = RemoteClient::new("OpenWhisper").with_timeout(Duration::from_secs(6));
        let device_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "RustyWhisper Client".to_owned());

        // Code pairing and an opted-in personal Tailscale device return directly.
        let code = pair_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(clean_pairing_code)
            .transpose()
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let request_id = self.pairing_attempts().begin();
        let trusted = if code.is_none() && via_tailscale == Some(true) {
            ow_remote::nearby::trusted_host(&self.servers.tailnet, &host, port).await
        } else {
            None
        };
        let direct = if let Some(code) = code {
            let result = client
                .pair_with_code(&host, port, &code, &device_name)
                .await
                .map_err(|e| ControllerError::InvalidInput(format!("Code pairing failed: {e}")))?;
            Some((result, format_sas(&code)))
        } else if let Some(fp) = trusted {
            self.pairing_attempts().request(&request_id)?;
            let result = client
                .pair_with_discovered_peer(&host, port, &device_name, fp)
                .await
                .map_err(|e| {
                    ControllerError::InvalidInput(format!("Tailscale pairing failed: {e}"))
                })?;
            Some((result, String::new()))
        } else {
            None
        };
        if let Some((result, sas_code)) = direct {
            let resolved_name = host_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| result.host_name.clone());
            let host_id = result.fingerprint.clone();
            self.persist_client_pairing(
                &request_id,
                &resolved_name,
                &format_address(&host, port),
                &result,
            )?;
            let _ = self.emit_remote_status();
            return Ok(RemotePairChallenge {
                request_id,
                host_id,
                host_name: resolved_name,
                address: format_address(&host, port),
                sas_code,
                fingerprint: result.fingerprint,
                expires_in_sec: 90,
                status: "paired".to_owned(),
            });
        }

        // Path B: Real TLS commit-reveal SAS pairing via `RemoteClient::request_pairing`.
        let (sas_tx, sas_rx) = tokio::sync::oneshot::channel::<(String, String)>();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        self.pairing_attempts().request(&request_id)?.cancel_tx = Some(cancel_tx);
        let (result_tx, result_rx) = tokio::sync::oneshot::channel::<
            Result<ow_remote::client::PairResult, ow_remote::RemoteError>,
        >();
        let host_bg = host.clone();
        let dev_bg = device_name.clone();
        let sas_tx_slot = std::sync::Mutex::new(Some(sas_tx));
        tokio::spawn(async move {
            let outcome = client
                .request_pairing_with_identity(
                    &host_bg,
                    port,
                    &dev_bg,
                    move |sas_raw, host_fp| {
                        if let Some(tx) = sas_tx_slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                        {
                            let _ = tx.send((sas_raw.to_owned(), host_fp.to_owned()));
                        }
                    },
                    Some(cancel_rx),
                )
                .await;
            let _ = result_tx.send(outcome);
        });

        // A fast host can answer before the UI receives the comparison digits.
        // Always deliver the authenticated challenge first. The result is kept
        // for the approval waiter until the host answers or the page closes.
        let (sas_raw, fingerprint) =
            match tokio::time::timeout(Duration::from_secs(8), sas_rx).await {
                Ok(Ok(pair)) => pair,
                Ok(Err(_)) => {
                    self.pairing_attempts().cancel(&request_id);
                    let message = match result_rx.await {
                        Ok(Err(err)) => format!("Remote pairing failed: {err}"),
                        _ => "Remote host closed the pairing request.".to_owned(),
                    };
                    return Err(ControllerError::InvalidInput(message));
                }
                Err(_) => {
                    self.pairing_attempts().cancel(&request_id);
                    return Err(ControllerError::InvalidInput(
                        "Timed out waiting for the host to show a pairing code.".to_owned(),
                    ));
                }
            };

        let resolved_name = host_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| host.clone());
        let host_id = fingerprint.clone();
        let sas_code = format_sas(&sas_raw);

        {
            let mut attempts = self.pairing_attempts();
            let request = attempts.request(&request_id)?;
            request.host_name.clone_from(&resolved_name);
            request.address = format_address(&host, port);
            request.result_rx = Some(result_rx);
        }

        Ok(RemotePairChallenge {
            request_id,
            host_id,
            host_name: resolved_name,
            address: format_address(&host, port),
            sas_code,
            fingerprint,
            expires_in_sec: 90,
            status: "awaiting_sas".to_owned(),
        })
    }

    /// Complete or cancel an in-flight client pairing request (`a18-pairing-request-ends-with-page`).
    pub fn confirm_remote_pair(
        &self,
        request_id: &str,
        approve: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        let canceled =
            || ControllerError::InvalidInput("This pairing request is no longer active.".into());
        if !approve {
            self.pairing_attempts().cancel(request_id);
            return Ok(self.emit_remote_status());
        }
        // The host owner makes the decision. Keep cancellation available for
        // the entire wait, including while the user is looking at the other PC.
        let (rx, host_name, address) = {
            let mut attempts = self.pairing_attempts();
            let request = attempts.request(request_id)?;
            let rx = request.result_rx.take().ok_or_else(canceled)?;
            (rx, request.host_name.clone(), request.address.clone())
        };
        let result = run_future_sync(rx)
            .and_then(Result::ok)
            .ok_or_else(canceled)
            .and_then(|reply| {
                reply.map_err(|err| ControllerError::InvalidInput(format!("Pairing failed: {err}")))
            });
        let pair = match result {
            Ok(pair) => pair,
            Err(error) => {
                let mut attempts = self.pairing_attempts();
                attempts.request(request_id)?;
                attempts.cancel(request_id);
                return Err(error);
            }
        };
        let name = if pair.host_name.trim().is_empty() {
            &host_name
        } else {
            &pair.host_name
        };
        self.persist_client_pairing(request_id, name, &address, &pair)?;
        Ok(self.emit_remote_status())
    }

    /// Forget the paired remote host, clear its keyring token, and revoke active peer sessions.
    pub fn forget_remote_host(&self) -> ControllerResult<RemoteStatusSummary> {
        let mut saves = self.pairing_attempts();
        saves.forget();
        // Keep the existing host and credential usable if the profile write fails
        // so the user can retry Forget.
        let legacy = {
            let mut settings = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let legacy = settings
                .remote
                .remote_engine_client
                .as_ref()
                .is_some_and(|client| client.contains_key("via_tailscale"));
            let mut next = settings.clone();
            next.replace_paired_client(None);
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &next)?;
            }
            *settings = next;
            legacy
        };
        self.speech_router.clear_remote_pairing();
        self.meetings.speech.speech.revoke_host();
        self.peers.history.close_session();
        *self
            .peers
            .history_expiry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.peers.mcp.revoke();
        *self
            .peers
            .mcp_expiry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let service = AppIdentity::openwhisper().credential_service;
        let key = if legacy {
            "remote_engine_token".to_owned()
        } else {
            profile_credential(&self.paths)
        };
        let _ = self.credential_store.remove(service, &key);
        drop(saves);
        let settings = self.get_settings();
        self.emit_ui_event("openwhisper://settings-updated", json!(settings));
        if settings.selected_backend == "remote" {
            self.emit_ui_event("speech:status", json!(self.get_runtime_status()));
        }
        Ok(self.emit_remote_status())
    }

    /// Enable or disable Remote Engine Host Mode (TLS + UDP `OWHISPER?1` discovery).
    pub async fn set_remote_host_mode(
        self: &Arc<Self>,
        enabled: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        self.servers
            .set_server_enabled(self, "remote_host", enabled)
            .await
            .map_err(ControllerError::InvalidInput)?;
        Ok(self.emit_remote_status())
    }

    /// Share again if this computer was sharing when it last closed.
    pub fn resume_sharing(self: &Arc<Self>) {
        if self.client_only() || !self.core_settings_snapshot().remote.remote_host_enabled {
            return;
        }
        let app = Arc::clone(self);
        crate::hotkeys_runtime::spawn_async(async move {
            if let Err(err) = app.set_remote_host_mode(true).await {
                warn!("Could not share this computer again: {err}");
            }
        });
    }

    /// Remember whether to share again after a restart.
    pub(crate) fn remember_sharing(&self, sharing: bool) {
        let saved = self.commit_core_settings(|now| {
            let mut next = now.clone();
            next.remote.remote_host_enabled = sharing;
            Ok(next)
        });
        if let Err(err) = saved {
            warn!("Could not save whether this computer shares: {err}");
        }
    }

    /// Computers paired with this one, from the settings file.
    #[must_use]
    pub fn saved_paired_computers(&self) -> Vec<ow_remote::PairedDevice> {
        paired_in(&self.core_settings_snapshot())
    }

    pub(crate) fn save_paired_computers(
        &self,
        devices: &[ow_remote::PairedDevice],
    ) -> ControllerResult<()> {
        self.commit_core_settings(|now| {
            let mut next = now.clone();
            next.remote.remote_host_devices = devices.iter().map(|d| json!(d)).collect();
            Ok(next)
        })
    }

    pub fn rename_remote_computer(
        self: &Arc<Self>,
        client_id: Option<&str>,
        name: &str,
    ) -> ControllerResult<RemoteStatusSummary> {
        if let Some(id) = client_id {
            if !self.servers.host_devices(self).rename_device(id, name) {
                return Err(ControllerError::InvalidInput(
                    "Check the computer name and pairing.".into(),
                ));
            }
        } else {
            self.commit_core_settings(|s| {
                let pairing = ow_remote::pairing::load_client_pairing(
                    &json!({"remote_engine_client":s.remote.remote_engine_client}),
                )
                .ok_or_else(|| ControllerError::InvalidInput("No computer is paired.".into()))?;
                let (updated, _) =
                    ow_remote::pairing::rename_client_host_pairing(&pairing, Some(name));
                let mut next = s.clone();
                if let Some(saved) = &mut next.remote.remote_engine_client {
                    saved.insert("host_name".into(), json!(updated.host_name));
                    if let Some(original) = updated.paired_name {
                        saved.insert("paired_name".into(), json!(original));
                    } else {
                        saved.remove("paired_name");
                    }
                }
                Ok(next)
            })?;
        }
        Ok(self.emit_remote_status())
    }

    pub fn cancel_remote_pair_code(&self) -> RemoteStatusSummary {
        self.servers.cancel_pair_code();
        self.emit_remote_status()
    }

    /// Generate a host-side 6-digit pairing code (valid 5 minutes).
    pub fn generate_remote_pair_code(&self) -> ControllerResult<RemotePairCodeResult> {
        self.servers.close_invite();
        let (code, expires_at) = self
            .servers
            .generate_remote_pair_code(Duration::from_secs(300))
            .map_err(ControllerError::InvalidInput)?;
        let _ = self.emit_remote_status();
        Ok(RemotePairCodeResult { code, expires_at })
    }

    /// Approve or deny a pending incoming SAS pairing request on the running Remote Host.
    pub fn respond_remote_pair_approval(
        &self,
        request_id: &str,
        approve: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        let _ = self
            .servers
            .respond_remote_approval(request_id, approve)
            .map_err(ControllerError::InvalidInput)?;
        Ok(self.emit_remote_status())
    }

    /// Forget the pairing and its grants. Its records stay on this host.
    pub fn revoke_remote_client(self: &Arc<Self>, client_id: &str) -> RemoteStatusSummary {
        self.servers.host_devices(self).remove_device(client_id);
        self.emit_remote_status()
    }

    /// Grant a time-bounded read-only peer history or peer MCP session (`a17-direct-history`, `a17-paired-mcp`).
    pub fn grant_remote_session(
        &self,
        kind: &str,
        peer_id: Option<String>,
        duration_minutes: Option<u32>,
    ) -> ControllerResult<RemoteStatusSummary> {
        let resolved_peer = peer_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| self.get_remote_status().paired_host_name)
            .unwrap_or_else(|| "paired-peer".to_owned());
        let mins = duration_minutes.unwrap_or(15).clamp(1, 60);
        let custom_deadline = Instant::now() + Duration::from_secs(u64::from(mins) * 60);

        match kind.trim().to_ascii_lowercase().as_str() {
            "history" => {
                // Refresh in-memory snapshot from local DB: dictations (capped at 20 per `a17-direct-history`)
                // AND local meeting metadata.
                let latest = self
                    .history_repo
                    .list(&HistoryFilter {
                        source: Some("dictation".to_owned()),
                        limit: PEER_HISTORY_MAX_DICTATIONS,
                        ..HistoryFilter::default()
                    })?
                    .entries
                    .into_iter()
                    .map(|entry| PeerHistoryDictation {
                        text: entry.effective_text().to_owned(),
                        id: entry.id,
                        timestamp: entry.created_at.to_rfc3339(),
                        model: entry.model.unwrap_or_else(|| "parakeet".to_owned()),
                        title: entry.title,
                    })
                    .collect();
                self.peers.history_source.replace_dictations(latest);

                let existing_meeting_ids: std::collections::HashSet<String> = self
                    .peers
                    .history_source
                    .meeting_metadata(100)
                    .into_iter()
                    .map(|m| m.id)
                    .collect();
                if let Ok(meetings) = self.meetings.repo.list(&MeetingFilter::default()) {
                    for m in meetings.into_iter().take(20) {
                        if existing_meeting_ids.contains(&m.id) {
                            continue;
                        }
                        let seg_count = self
                            .meetings
                            .repo
                            .list_segments(&m.id)
                            .map(|s| s.len())
                            .unwrap_or(0);
                        self.peers
                            .history_source
                            .push_meeting(PeerHistoryMeetingMeta {
                                id: m.id,
                                title: m.title,
                                started_at: m.started_at.to_rfc3339(),
                                ended_at: m.ended_at.map(|t| t.to_rfc3339()),
                                status: m.status,
                                segment_count: seg_count,
                            });
                    }
                }

                let _ = self
                    .peers
                    .history
                    .open_session(&resolved_peer, &resolved_peer, None);
                *self
                    .peers
                    .history_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(custom_deadline);
            }
            "mcp" => {
                let _ = self.peers.mcp.grant(&resolved_peer);
                *self
                    .peers
                    .mcp_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(custom_deadline);
            }
            other => {
                return Err(ControllerError::InvalidInput(format!(
                    "Unknown remote session grant kind: {other}"
                )));
            }
        }
        Ok(self.emit_remote_status())
    }

    /// Revoke an active peer history or peer MCP grant.
    pub fn revoke_remote_session(&self, kind: &str) -> ControllerResult<RemoteStatusSummary> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "history" => {
                self.peers.history.close_session();
                *self
                    .peers
                    .history_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            "mcp" => {
                self.peers.mcp.revoke();
                *self
                    .peers
                    .mcp_expiry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            other => {
                return Err(ControllerError::InvalidInput(format!(
                    "Unknown remote session grant kind: {other}"
                )));
            }
        }
        Ok(self.emit_remote_status())
    }

    /// Query up to 20 dictations from the currently active read-only peer history session.
    pub fn list_peer_history(&self, limit: Option<usize>) -> ControllerResult<Vec<UiHistoryEntry>> {
        // Enforce custom duration expiry before querying.
        {
            let mut exp = self
                .peers
                .history_expiry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(deadline) = *exp
                && Instant::now() >= deadline
            {
                *exp = None;
                self.peers.history.close_session();
            }
        }
        let Some(sess) = self.peers.history.active_session() else {
            return Ok(Vec::new());
        };
        let cap = limit
            .unwrap_or(PEER_HISTORY_MAX_DICTATIONS)
            .min(PEER_HISTORY_MAX_DICTATIONS);
        let val = self
            .peers
            .history
            .query(&sess.device_id, "transcriptions", &json!({ "limit": cap }))
            .map_err(ControllerError::InvalidInput)?;
        let items = val
            .get("entries")
            .or_else(|| val.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| text.chars().take(48).collect());
            let created_at = item
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let duration_ms = (item
                .get("duration_s")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * 1000.0)
                .round() as i64;
            let model_id = item
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("parakeet")
                .to_owned();
            let word_count = text.split_whitespace().count() as i64;
            out.push(UiHistoryEntry {
                dictation_stats: None,
                details: None,
                source_name: item
                    .get("source_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                origin_device_id: None,
                origin_device_name: None,
                id,
                reference: None,
                title,
                text: text.clone(),
                raw_text: text,
                version: None,
                ai_text: None,
                created_at,
                duration_ms,
                word_count,
                source: "dictation".to_owned(),
                model_id,
                app_context: item
                    .get("app_name")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                tags: vec!["peer-history".to_owned()],
                starred: false,
                cleaned_up: false,
                annotations: None,
                audio_path: None,
            });
        }
        Ok(out)
    }

    /// Manually transfer selected dictations, meetings or Walkthroughs to the paired host via real
    /// `ow_remote::records::ManualRecordSync` over TLS (`a17-retention`).
    pub fn transfer_remote_records(
        &self,
        record_ids: Vec<String>,
        kind: &str,
        include_audio: bool,
    ) -> ControllerResult<TransferRemoteRecordsResult> {
        self.transfer_remote_records_for(None, record_ids, kind, include_audio)
    }

    pub fn transfer_remote_records_for(
        &self,
        scope: Option<&str>,
        record_ids: Vec<String>,
        kind: &str,
        include_audio: bool,
    ) -> ControllerResult<TransferRemoteRecordsResult> {
        let _guard = match self
            .backup_gate
            .try_acquire_activity(GateActivity::RemoteHostTransfer)
        {
            Ok(g) => g,
            Err(err) => {
                return Ok(TransferRemoteRecordsResult {
                    transferred: 0,
                    busy: true,
                    message: err.to_string(),
                });
            }
        };

        let Some((pairing, token)) = self.load_active_remote_pairing_and_token() else {
            return Ok(TransferRemoteRecordsResult {
                transferred: 0,
                busy: false,
                message: "No paired remote host configured.".to_owned(),
            });
        };
        if scope
            .is_some_and(|expected| ow_remote::record_browser::pairing_scope(&pairing) != expected)
        {
            return Err(ControllerError::InvalidInput(
                "The paired computer changed. Select the records again.".into(),
            ));
        }
        let host_name = pairing.host_name.clone();
        let kind_norm = match kind.trim().to_ascii_lowercase().as_str() {
            "walkthrough" | "walkthroughs" => "walkthrough",
            "meeting" | "meetings" => "meeting",
            "dictation" | "dictations" => "dictation",
            _ => return Err(ControllerError::InvalidInput("Unknown record type.".into())),
        };

        let mut payloads = Vec::new();
        for rid in record_ids {
            let payload = if kind_norm == "walkthrough" {
                let ready = self
                    .walkthroughs
                    .library
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|w| {
                        w.detail.id == rid && w.detail.status == "ready" && w.session.is_none()
                    });
                if !ready {
                    return Err(ControllerError::InvalidInput(
                        "Choose a finished Walkthrough.".into(),
                    ));
                }
                self.manual_record_sync
                    .prepare_walkthrough(&self.save_folders().captures, &rid)
            } else {
                let export = if kind_norm == "meeting" {
                    let Some(m) = self.meetings.repo.get(&rid)? else {
                        continue;
                    };
                    ow_db::remote_records::meeting(&self.meetings.repo, &m, include_audio)?
                } else {
                    let Some(entry) = self.history_repo.get(&rid)? else {
                        continue;
                    };
                    ow_db::remote_records::dictation(&entry, include_audio)
                };
                self.manual_record_sync.prepare_file_upload(
                    kind_norm,
                    &rid,
                    export.manifest,
                    export.files,
                    include_audio,
                )
            }
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
            payloads.push(payload);
        }

        if payloads.is_empty() {
            return Ok(TransferRemoteRecordsResult {
                transferred: 0,
                busy: false,
                message: format!("No matching {kind_norm} records found to transfer."),
            });
        }

        let sync = Arc::clone(&self.manual_record_sync);
        let options = self.remote_options.clone();
        let upload_outcome = run_future_sync(async move {
            let conn = RemoteConnection::connect(&pairing, &token, options)
                .await
                .map_err(|e| e.to_string())?;
            let mut uploaded = 0usize;
            for payload in &payloads {
                sync.upload_over_connection(&conn, payload)
                    .await
                    .map_err(|e| e.to_string())?;
                uploaded += 1;
            }
            conn.close();
            Ok::<usize, String>(uploaded)
        });

        match upload_outcome {
            Some(Ok(transferred)) => Ok(TransferRemoteRecordsResult {
                transferred,
                busy: false,
                message: format!("Copied {transferred} {kind_norm} record(s) to {host_name}."),
            }),
            Some(Err(err)) => {
                let is_busy = err.to_ascii_lowercase().contains("busy")
                    || err.to_ascii_lowercase().contains("backup");
                Ok(TransferRemoteRecordsResult {
                    transferred: 0,
                    busy: is_busy,
                    message: format!("Remote transfer failed: {err}"),
                })
            }
            None => Err(ControllerError::InvalidInput(
                "Async runtime unavailable for remote record transfer.".to_owned(),
            )),
        }
    }

    /// Bring back transferred dictations from the paired host over TLS via
    /// `ow_remote::records::ManualRecordSync::restore_missing_dictations` (`a17-retention`: dictations only).
    pub fn bring_back_remote_dictations(
        &self,
    ) -> ControllerResult<BringBackRemoteDictationsResult> {
        self.bring_back_remote_dictations_for(None)
    }

    pub fn bring_back_remote_dictations_for(
        &self,
        scope: Option<&str>,
    ) -> ControllerResult<BringBackRemoteDictationsResult> {
        let _guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::RemoteHostTransfer)?;
        let Some((pairing, token)) = self.load_active_remote_pairing_and_token() else {
            return Ok(BringBackRemoteDictationsResult {
                returned: 0,
                message: "No paired remote host configured.".to_owned(),
            });
        };

        if scope
            .is_some_and(|expected| ow_remote::record_browser::pairing_scope(&pairing) != expected)
        {
            return Err(ControllerError::InvalidInput(
                "The paired computer changed. Check the connection again.".into(),
            ));
        }
        let sync = Arc::clone(&self.manual_record_sync);
        let repo = self.history_repo.clone();
        let recordings = self.save_folders().recordings;
        let options = self.remote_options.clone();
        let (saved, error) = run_future_sync(async move {
            let mut saved = Vec::new();
            let result = async {
                let conn = RemoteConnection::connect(&pairing, &token, options).await?;
                let db_error =
                    |e: ow_db::DbError| ow_remote::RemoteError::HistoryUnavailable(e.to_string());
                let outcome = sync
                    .restore_missing_dictations(
                        &conn,
                        &recordings,
                        |id| repo.contains_id(id).map_err(db_error),
                        |id, manifest, audio| {
                            let mut entry = ow_db::remote_records::restored_dictation(id, manifest)
                                .map_err(db_error)?;
                            entry.audio_path = audio.map(|path| path.display().to_string());
                            saved.push(repo.insert(entry).map_err(db_error)?.id);
                            Ok(())
                        },
                    )
                    .await;
                conn.close();
                outcome
            }
            .await;
            (saved, result.err())
        })
        .ok_or_else(|| {
            ControllerError::InvalidInput(
                "Async runtime unavailable for remote bring-back.".to_owned(),
            )
        })?;
        for id in &saved {
            self.event_emitter
                .emit("history:changed", json!({"action":"created","entryId":id}));
        }
        let returned = saved.len();
        let message = match (returned, error) {
            (0, Some(err)) => format!("Could not bring back dictations. {err}"),
            (n, Some(err)) => format!("Restored {n} before the transfer stopped. {err}"),
            (0, None) => "No new dictations to bring back.".to_owned(),
            (1, None) => "Brought back one dictation to this computer.".to_owned(),
            (n, None) => format!("Brought back {n} dictations to this computer."),
        };
        Ok(BringBackRemoteDictationsResult { returned, message })
    }
}
