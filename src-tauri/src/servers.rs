//! Managed background Tokio server handles for OpenWhisper:
//! - Loopback History REST API (`:8766`, `ow_automation::api`)
//! - Loopback Live/MCP HTTP server (`:8767`, `ow_automation::api` + `ow_automation::mcp`)
//! - Remote Engine TLS WebSocket host (`:47821`, `ow_remote::host`)
//! - Embedded Meeting Dashboard `axum` server (`ow_meeting::web::DashboardServer`, serving Host/Guest SPA on `GET /m/{token}`)
//!
//! Every server binds cleanly on demand and stops/aborts cleanly in `shutdown()`.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use chrono::Utc;
use ow_automation::actions::catalog::PublicAction;
use ow_automation::api::auth::AuthConfig;
use ow_automation::api::control::{AppControlError, AppControlPort, LiveState};
use ow_automation::api::router::{ApiConfig, ApiState, build_router};
use ow_automation::hooks::event_bus::EventBus;
use ow_automation::hooks::filters::FilterLeaseRegistry;
use ow_automation::mcp::protocol::McpServer;
use ow_automation::mcp::setup::{MeetingAgentAccess, MeetingAgentAction, meeting_notes_prompt};
use ow_automation::mcp::tools::{McpSessionPolicy, McpToolRegistry};
use ow_automation::{DEFAULT_HISTORY_API_PORT, DEFAULT_MCP_PORT};
use ow_core::{AppIdentity, AppSettings, DictationState, JobSource, MeetingServerBind};
use ow_db::Database;
use ow_meeting::web::auth::TokenPair;
use ow_meeting::web::routes::{DashboardControl, DashboardControls, DashboardState};
use ow_meeting::web::server::{DashboardServer, DashboardServerConfig};
use ow_meeting::web::ws::WsHub;
use ow_remote::RemoteError;
use ow_remote::ai_host::HostAi;
use ow_remote::discovery::{DiscoveryHostInfo, DiscoveryResponder};
use ow_remote::host::{
    HostEngineUpdates, RemoteHostConfig, RemoteHostRuntimeController, RemoteHostServer,
};
use ow_remote::invite::InviteLink;
use ow_remote::invite_server::{DEFAULT_INVITE_PORT, HostCardSource, INVITE_TTL, InviteServer};
use ow_remote::mcp_session::McpListenerPort;
use ow_remote::pairing::{DeviceRegistry, PairedDevice};
use ow_remote::tls::ensure_host_identity;
use ow_remote::wire::DEFAULT_PORT as REMOTE_DEFAULT_PORT;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;

use crate::controller::{AppController, UiAppSettingsPatch};
use crate::phase8_dtos::{RemoteConnectedClient, RemotePendingApproval};

// ---------------------------------------------------------------------------
// IPC DTOs mirroring `ui/src/lib/ipc.ts` 1:1
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ServerEndpointStatus {
    pub running: bool,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteHostEndpointStatus {
    pub running: bool,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingDashboardEndpointStatus {
    pub running: bool,
    pub auto_start: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ServerStatuses {
    pub history_api: ServerEndpointStatus,
    pub mcp_server: ServerEndpointStatus,
    pub remote_host: RemoteHostEndpointStatus,
    pub meeting_dashboard: MeetingDashboardEndpointStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SetServerEnabledResult {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingDashboardLinks {
    pub host_url: String,
    pub guest_url: String,
}

// ---------------------------------------------------------------------------
// Running Server Handles
// ---------------------------------------------------------------------------

struct AxumServerHandle {
    addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: JoinHandle<()>,
}

impl AxumServerHandle {
    fn stop_now(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.join.abort();
    }

    async fn stop_graceful(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut self.join).await;
        self.join.abort();
    }
}

fn remote_host_addresses(bind: Ipv4Addr) -> Vec<String> {
    if !bind.is_unspecified() {
        return vec![bind.to_string()];
    }
    ow_remote::lan_address::host_addresses_from(
        &crate::controller::lan_interfaces(),
        &ow_remote::lan_address::own_addresses(),
    )
}

/// A paired computer as the app shows it.
pub(crate) fn paired_client(device: PairedDevice, online: bool) -> RemoteConnectedClient {
    let or = |text: String, other: String| if text.is_empty() { other } else { text };
    RemoteConnectedClient {
        id: device.id,
        name: device.name,
        address: or(device.via, "paired".to_owned()),
        connected_since: or(device.last_seen, device.paired_at),
        online,
    }
}

// Keep the credential actually bound to this listener. The credential store
// can change independently while a session is running.
struct LocalMcp {
    server: AxumServerHandle,
    token: String,
    leases: FilterLeaseRegistry,
}

impl LocalMcp {
    async fn stop(self) {
        self.leases.close_listener();
        self.server.stop_graceful().await;
    }
}

struct DashboardHandle {
    server: DashboardServer,
    fallback_tokens: TokenPair,
    bind: MeetingServerBind,
    requested_port: u16,
}

struct DesktopMeetingControls(Weak<AppController>);

#[async_trait::async_trait]
impl DashboardControls for DesktopMeetingControls {
    fn local_judge(&self, review: bool) -> Option<Arc<dyn ow_ai::judge::FastJudge>> {
        self.0.upgrade()?.build_archive_judge(review)
    }

    fn read_sources(
        &self,
        id: &str,
    ) -> Option<Arc<dyn ow_meeting::agent::tools::ReadSourceProvider>> {
        Some(self.0.upgrade()?.build_meeting_read_sources(id))
    }

    fn delete_saved(&self, id: &str) -> Result<bool, String> {
        self.0
            .upgrade()
            .ok_or("Desktop app closed.")?
            .delete_meeting(id)
            .map_err(|e| e.to_string())
    }

    async fn control(&self, id: &str, control: DashboardControl) -> Result<(), String> {
        let app = self.0.upgrade().ok_or("Desktop app closed.")?;
        match control {
            DashboardControl::Pause => app.pause_meeting(id),
            DashboardControl::Resume => app.resume_meeting(id),
            DashboardControl::End => app.stop_meeting(id).await,
        }
        .map(|_| ())
        .map_err(|err| err.to_string())
    }

    fn insights_changed(&self, id: &str, enabled: bool) {
        if let Some(app) = self.0.upgrade() {
            app.publish_meeting_insights(id, enabled);
        }
    }

    fn saved_destination(
        &self,
        meeting: &ow_db::meetings::Meeting,
    ) -> Option<ow_meeting::consent::ConsentDestination> {
        ow_meeting::consent::saved_destination(&self.0.upgrade()?.core_settings_snapshot(), meeting)
    }

    fn report_runner(
        &self,
        id: &str,
        dest: &ow_meeting::consent::ConsentDestination,
    ) -> Option<Arc<ow_meeting::intel::CustomReportRunner>> {
        self.0.upgrade()?.local_report_runner(id, dest).ok()
    }

    fn insights_destination(&self) -> Option<ow_meeting::consent::ConsentDestination> {
        let settings = self.0.upgrade()?.core_settings_snapshot();
        settings.meetings.builtin_note_taker()?;
        Some(crate::meeting_runtime::notes_destination(&settings))
    }
}

/// Coordinates the 4 background HTTP/WS/TLS servers owned by [`AppController`].
pub struct BackgroundServers {
    // Injected before any listeners start. A test host must never be visible on the LAN.
    sharing_ip: Ipv4Addr,
    history_api: Mutex<Option<AxumServerHandle>>,
    mcp_server: Arc<Mutex<Option<LocalMcp>>>,
    mcp_change: tokio::sync::Mutex<()>,
    remote_host: Mutex<Option<RemoteHostServer>>,
    pub(crate) engine_updates: HostEngineUpdates,
    pub(crate) tailnet: Arc<ow_remote::tailscale::Tailnet>,
    host_devices: OnceLock<Arc<DeviceRegistry>>,
    approval_watcher: Mutex<Option<JoinHandle<()>>>,
    discovery_responder: Mutex<Option<DiscoveryResponder>>,
    /// The page of the open invite, and its server.
    invite: Mutex<Option<(String, InviteServer)>>,
    meeting_dashboard: Mutex<Option<DashboardHandle>>,
    /// Optional port overrides (`Some(0)` in tests to avoid port collisions).
    port_overrides: Mutex<ServerPortOverrides>,
    session_api_token: String,
}

#[derive(Debug, Clone, Default)]
pub struct ServerPortOverrides {
    pub history_api_port: Option<u16>,
    pub mcp_port: Option<u16>,
    pub remote_host_port: Option<u16>,
    pub meeting_dashboard_port: Option<u16>,
    pub invite_port: Option<u16>,
}

/// What an invite says about the running host.
pub struct RemoteHostDetails {
    pub name: String,
    pub port: u16,
    pub fingerprint: String,
}

impl Default for BackgroundServers {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundServers {
    #[must_use]
    pub fn new() -> Self {
        Self::with_sharing_ip(Ipv4Addr::UNSPECIFIED)
    }

    pub(crate) fn loopback() -> Self {
        Self::with_sharing_ip(Ipv4Addr::LOCALHOST)
    }

    fn with_sharing_ip(sharing_ip: Ipv4Addr) -> Self {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            sharing_ip,
            history_api: Mutex::new(None),
            mcp_server: Arc::default(),
            mcp_change: tokio::sync::Mutex::new(()),
            remote_host: Mutex::new(None),
            engine_updates: HostEngineUpdates::default(),
            tailnet: Arc::default(),
            host_devices: OnceLock::new(),
            approval_watcher: Mutex::new(None),
            discovery_responder: Mutex::new(None),
            invite: Mutex::new(None),
            meeting_dashboard: Mutex::new(None),
            port_overrides: Mutex::new(ServerPortOverrides::default()),
            session_api_token: token,
        }
    }

    #[must_use]
    pub(crate) fn advertised_addresses(&self) -> Vec<String> {
        remote_host_addresses(self.sharing_ip)
    }

    fn host_url(&self, port: u16) -> String {
        let address = self.advertised_addresses().into_iter().next();
        format!("tls://{}:{port}", address.as_deref().unwrap_or("127.0.0.1"))
    }

    #[must_use]
    pub fn remote_host_details(&self) -> Option<RemoteHostDetails> {
        let host = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        host.as_ref().map(|host| RemoteHostDetails {
            name: host.name().to_owned(),
            port: host.port(),
            fingerprint: host.fingerprint().to_owned(),
        })
    }

    #[must_use]
    pub fn invite_port(&self, chosen: u16) -> u16 {
        let overrides = self
            .port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match (overrides.invite_port, chosen) {
            (Some(port), _) => port,
            (None, 0) => DEFAULT_INVITE_PORT,
            (None, port) => port,
        }
    }

    /// Serve `invite` and return its page. An earlier invite ends.
    pub async fn open_invite(
        &self,
        port: u16,
        card: HostCardSource,
        invite: InviteLink,
    ) -> Result<(String, InviteLink, Duration), RemoteError> {
        // The old page holds the port, so it goes first.
        let old = self
            .invite
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((_, server)) = old {
            server.stop().await;
        }
        let server = InviteServer::start((self.sharing_ip, port).into(), card).await?;
        let page = server.open(invite.clone(), INVITE_TTL);
        *self
            .invite
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((page.clone(), server));
        Ok((page, invite, INVITE_TTL))
    }

    /// The open invite's page, what it says, and how long it still works.
    #[must_use]
    pub fn invite_page(&self) -> Option<(String, InviteLink, Duration)> {
        let mut open = self
            .invite
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (page, server) = open.as_ref()?;
        if let Some((invite, left)) = server.active() {
            return Some((page.clone(), invite, left));
        }
        // It ran out. Stop serving.
        *open = None;
        None
    }

    /// Stop serving the invite and stop taking its code.
    pub fn close_invite(&self) {
        let closed = self
            .invite
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let host = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(_), Some(host)) = (closed, host.as_ref()) {
            host.code_pairing().close();
        }
    }

    /// Update the `keep_records` flag on a running Remote Engine Host.
    pub fn set_remote_host_keep_records(&self, keep: bool) {
        if let Some(ref srv) = *self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            srv.set_keep_records(keep);
        }
    }

    /// Update the `allow_model_management` flag on a running Remote Engine Host.
    pub fn set_remote_host_model_management(&self, allowed: bool) {
        if let Some(ref srv) = *self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            srv.set_model_management(allowed);
        }
    }

    pub fn set_remote_host_tailscale_trust(&self, enabled: bool) {
        if let Some(host) = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            host.set_tailscale_pairing(enabled);
        }
    }

    /// Override bind ports (e.g. `0` for OS-assigned ephemeral ports in headless tests).
    pub fn set_port_overrides(&self, overrides: ServerPortOverrides) {
        *self
            .port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = overrides;
    }

    #[must_use]
    pub fn session_api_token(&self) -> &str {
        &self.session_api_token
    }

    /// Snapshot status of all 4 background servers.
    #[must_use]
    pub fn statuses(&self, settings: &AppSettings) -> ServerStatuses {
        let history_api = {
            let guard = self
                .history_api
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.as_ref() {
                Some(h) => ServerEndpointStatus {
                    running: true,
                    url: format!("http://{}", h.addr),
                },
                None => ServerEndpointStatus {
                    running: false,
                    url: format!("http://127.0.0.1:{DEFAULT_HISTORY_API_PORT}"),
                },
            }
        };

        let mcp_server = self.mcp_status(settings);

        let remote_host = {
            let guard = self
                .remote_host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let default_port = if settings.remote.remote_host_port == 0 {
                REMOTE_DEFAULT_PORT
            } else {
                settings.remote.remote_host_port
            };
            match guard.as_ref() {
                Some(srv) => RemoteHostEndpointStatus {
                    running: true,
                    url: self.host_url(srv.port()),
                    fingerprint: Some(srv.fingerprint().to_owned()),
                },
                None => RemoteHostEndpointStatus {
                    running: false,
                    url: self.host_url(default_port),
                    fingerprint: None,
                },
            }
        };

        let meeting_dashboard = {
            let guard = self
                .meeting_dashboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.as_ref() {
                Some(h) => {
                    let base = h.server.base_url();
                    let host_url = h
                        .server
                        .host_url()
                        .unwrap_or_else(|| format!("{base}/m/{}", h.fallback_tokens.host));
                    let guest_url = h
                        .server
                        .guest_url()
                        .unwrap_or_else(|| format!("{base}/m/{}", h.fallback_tokens.guest));
                    MeetingDashboardEndpointStatus {
                        running: true,
                        auto_start: settings.meetings.meeting_web_ui_enabled,
                        host_url: Some(host_url),
                        guest_url: Some(guest_url),
                    }
                }
                None => MeetingDashboardEndpointStatus {
                    running: false,
                    auto_start: settings.meetings.meeting_web_ui_enabled,
                    host_url: None,
                    guest_url: None,
                },
            }
        };

        ServerStatuses {
            history_api,
            mcp_server,
            remote_host,
            meeting_dashboard,
        }
    }

    pub(crate) fn with_remote_host<T>(
        &self,
        read: impl FnOnce(Option<&RemoteHostServer>) -> T,
    ) -> T {
        let host = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        read(host.as_ref())
    }

    pub fn remote_engine_changed(&self) {
        self.with_remote_host(|host| {
            if let Some(host) = host {
                host.engine_changed();
            }
        });
    }

    /// Paired computers cache these defaults in their authenticated ready frame.
    pub(crate) fn remote_defaults_changed(&self) {
        self.with_remote_host(|host| {
            if let Some(host) = host {
                host.bump_engine_identity();
                host.engine_changed();
            }
        });
    }

    /// Extract remote host runtime details for `get_remote_status()`.
    #[must_use]
    pub fn remote_host_info(&self) -> Option<(u16, String, usize, Vec<String>)> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(|srv| {
            (
                srv.port(),
                srv.fingerprint().to_owned(),
                srv.registry().list().len(),
                srv.connected_device_ids(),
            )
        })
    }

    pub fn cancel_pair_code(&self) {
        self.close_invite();
        if let Some(host) = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            host.code_pairing().close();
        }
    }

    /// Generate a fresh single-use 6-digit pairing code on the running Remote Host.
    pub fn generate_remote_pair_code(&self, ttl: Duration) -> Result<(String, String), String> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(srv) = guard.as_ref() else {
            return Err("Remote Engine Host Mode is not running.".to_owned());
        };
        let code = srv.code_pairing().open(ttl);
        let expires_at =
            (Utc::now() + chrono::Duration::seconds(ttl.as_secs() as i64)).to_rfc3339();
        Ok((code, expires_at))
    }

    /// A failed invite must not leave an undisclosed pairing code active.
    /// Hold the same lock as generation so a later request keeps its own code.
    pub(crate) fn revoke_failed_invite(&self, code: &str) {
        let host = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(host) = host.as_ref()
            && host
                .code_pairing()
                .status()
                .is_some_and(|active| active.code == code)
        {
            host.code_pairing().close();
        }
    }

    /// Return currently active host 6-digit pairing code and approximate expiry ISO timestamp.
    #[must_use]
    pub fn active_pair_code(&self) -> Option<(String, String)> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let srv = guard.as_ref()?;
        let status = srv.code_pairing().status()?;
        let expires_at = (Utc::now()
            + chrono::Duration::seconds(status.expires_in.as_secs() as i64))
        .to_rfc3339();
        Some((status.code, expires_at))
    }

    /// Return any pending incoming SAS pairing approval request on the running Remote Host.
    #[must_use]
    pub fn pending_remote_approval(&self) -> Option<RemotePendingApproval> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let srv = guard.as_ref()?;
        let req = srv.approval_pairing().pending_request()?;
        let rem_secs = req
            .expires_at
            .saturating_duration_since(std::time::Instant::now())
            .as_secs();
        let expires_at = (Utc::now() + chrono::Duration::seconds(rem_secs as i64)).to_rfc3339();
        Some(RemotePendingApproval {
            request_id: req.id,
            client_name: req.name,
            client_address: req.address,
            sas_code: req.formatted_sas,
            expires_at,
        })
    }

    /// Answer a pending incoming SAS pairing request on the running Remote Host.
    pub fn respond_remote_approval(&self, request_id: &str, approve: bool) -> Result<bool, String> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(srv) = guard.as_ref() else {
            return Err("Remote Engine Host Mode is not running.".to_owned());
        };
        Ok(srv.approval_pairing().answer_request(request_id, approve))
    }

    /// Paired computers and whether each is connected, or `None` while sharing is off.
    #[must_use]
    pub fn remote_connected_clients(&self) -> Option<Vec<RemoteConnectedClient>> {
        let guard = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let srv = guard.as_ref()?;
        let online = srv.connected_device_ids();
        Some(
            srv.registry()
                .list()
                .into_iter()
                .map(|dev| {
                    let here = online.contains(&dev.id);
                    paired_client(dev, here)
                })
                .collect(),
        )
    }

    /// The host UI and TLS service share one registry, including while
    /// sharing is stopped or restarting. The callback keeps no strong cycle.
    pub(crate) fn host_devices(&self, controller: &Arc<AppController>) -> Arc<DeviceRegistry> {
        Arc::clone(self.host_devices.get_or_init(|| {
            let owner = Arc::downgrade(controller);
            Arc::new(
                DeviceRegistry::with_devices(controller.saved_paired_computers()).try_saved_by(
                    move |devices| {
                        let app = owner.upgrade().ok_or_else(|| {
                            RemoteError::InvalidInput("The host is closing.".into())
                        })?;
                        app.save_paired_computers(&devices)
                            .map_err(|e| RemoteError::InvalidInput(e.to_string()))
                    },
                ),
            )
        }))
    }

    /// The running host's list of paired computers.
    #[must_use]
    pub fn remote_registry(&self) -> Option<Arc<DeviceRegistry>> {
        self.remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(RemoteHostServer::registry)
    }

    /// Start or stop one of the 4 managed background servers.
    pub async fn set_server_enabled(
        &self,
        controller: &Arc<AppController>,
        server: &str,
        enabled: bool,
    ) -> Result<SetServerEnabledResult, String> {
        let key = server.trim().to_ascii_lowercase();
        match key.as_str() {
            "history_api" | "historyapi" => {
                if enabled {
                    let url = self.start_history_api(controller).await?;
                    Ok(SetServerEnabledResult {
                        running: true,
                        url: Some(url.clone()),
                        message: Some(format!("History API listening on {url}")),
                    })
                } else {
                    self.stop_history_api().await;
                    Ok(SetServerEnabledResult {
                        running: false,
                        url: None,
                        message: Some("History API stopped.".to_owned()),
                    })
                }
            }
            "mcp_server" | "mcpserver" | "mcp" => {
                let _change = self.mcp_change.lock().await;
                if enabled {
                    let port = self.mcp_port(&controller.core_settings_snapshot());
                    let url = self.start_mcp_server(controller, port).await?;
                    Ok(SetServerEnabledResult {
                        running: true,
                        url: Some(url.clone()),
                        message: Some(format!("Live / MCP server listening on {url}")),
                    })
                } else {
                    self.stop_mcp_server().await;
                    Ok(SetServerEnabledResult {
                        running: false,
                        url: None,
                        message: Some("Live / MCP server stopped.".to_owned()),
                    })
                }
            }
            "remote_host" | "remotehost" => {
                if enabled {
                    let url = self.start_remote_host(controller).await?;
                    controller.remember_sharing(true);
                    Ok(SetServerEnabledResult {
                        running: true,
                        url: Some(url.clone()),
                        message: Some(format!("Remote Engine Host listening on {url}")),
                    })
                } else {
                    self.stop_remote_host().await;
                    controller.remember_sharing(false);
                    Ok(SetServerEnabledResult {
                        running: false,
                        url: None,
                        message: Some("Remote Engine Host stopped.".to_owned()),
                    })
                }
            }
            "meeting_dashboard" | "meetingdashboard" => {
                let url = if enabled {
                    Some(self.ensure_meeting_dashboard(controller).await?.host_url)
                } else {
                    self.stop_meeting_dashboard().await;
                    None
                };
                if let Err(err) = controller.commit_core_settings(|current| {
                    let mut settings = current.clone();
                    settings.meetings.meeting_web_ui_enabled = enabled;
                    Ok(settings)
                }) {
                    if enabled {
                        self.stop_meeting_dashboard().await;
                    }
                    return Err(format!("Could not save browser sharing preference: {err}"));
                }
                Ok(SetServerEnabledResult {
                    running: enabled,
                    url,
                    message: Some(
                        if enabled {
                            "Dashboard started. Browser sharing is on for future meetings."
                        } else {
                            "Dashboard stopped. Browser sharing is off for future meetings."
                        }
                        .to_owned(),
                    ),
                })
            }
            other => Err(format!("Unknown server identifier: {other}")),
        }
    }

    async fn start_history_api(&self, controller: &Arc<AppController>) -> Result<String, String> {
        {
            let guard = self
                .history_api
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ref existing) = *guard {
                return Ok(format!("http://{}", existing.addr));
            }
        }

        let port = self
            .port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .history_api_port
            .unwrap_or(DEFAULT_HISTORY_API_PORT);

        let token = self.resolve_api_token(controller);
        let auth = AuthConfig::loopback(token).map_err(|e| e.to_string())?;
        let mut config = ApiConfig::history_only(auth);
        config.port = port;
        let bind_addr = config.socket_addr();

        let control: Arc<dyn AppControlPort> =
            Arc::new(ControllerAppControl::new(Arc::downgrade(controller)));
        let state = Arc::new(ApiState {
            config,
            db: controller.database().clone(),
            bus: controller.event_bus().clone(),
            leases: controller.hook_engines().leases.clone(),
            control,
            mcp: None,
        });

        let handle = spawn_axum_server(bind_addr, build_router(state)).await?;
        let url = format!("http://{}", handle.addr);
        info!(%url, "Started loopback History API server");

        let mut guard = self
            .history_api
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = guard.replace(handle) {
            prev.stop_now();
        }
        Ok(url)
    }

    async fn stop_history_api(&self) {
        let existing = self
            .history_api
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = existing {
            handle.stop_graceful().await;
            info!("Stopped loopback History API server");
        }
    }

    fn mcp_port(&self, settings: &AppSettings) -> u16 {
        let configured = settings.automation.mcp_port;
        self.port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mcp_port
            .unwrap_or(if configured == 0 {
                DEFAULT_MCP_PORT
            } else {
                configured
            })
    }

    pub(crate) fn mcp_running_probe(&self) -> impl Fn() -> bool + Clone + Send + Sync + 'static {
        let listener = Arc::downgrade(&self.mcp_server);
        move || {
            listener.upgrade().is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|local| !local.server.join.is_finished())
            })
        }
    }

    fn mcp_status(&self, settings: &AppSettings) -> ServerEndpointStatus {
        let addr = self
            .mcp_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .filter(|s| !s.server.join.is_finished())
            .map(|s| s.server.addr);
        ServerEndpointStatus {
            running: addr.is_some(),
            url: addr.map_or_else(
                || format!("http://127.0.0.1:{}", self.mcp_port(settings)),
                |addr| format!("http://{addr}"),
            ),
        }
    }

    pub fn meeting_agent_access(&self, settings: &AppSettings) -> MeetingAgentAccess {
        let status = self.mcp_status(settings);
        MeetingAgentAccess::new(settings, status.running, format!("{}/mcp", status.url))
    }

    pub(crate) fn copy_mcp_setup(
        &self,
        kind: ow_automation::mcp::setup::McpSetupKind,
        expected_url: &str,
        clipboard: &dyn ow_platform::clipboard::ClipboardPort,
    ) -> Result<(), String> {
        let setup = {
            let guard = self
                .mcp_server
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let active = guard
                .as_ref()
                .filter(|s| !s.server.join.is_finished())
                .ok_or("Start the local MCP server before copying setup details.")?;
            let url = format!("http://{}/mcp", active.server.addr);
            if expected_url != url {
                return Err(
                    "The MCP address has changed. Review the new address and try again.".into(),
                );
            }
            kind.for_clipboard(&url, &ow_remote::wire::local_hostname(), &active.token)?
        };
        clipboard
            .write_text(&setup)
            .map_err(|_| "The clipboard is unavailable. Try copying again.".to_owned())
    }

    /// The prompt, including any requested connection details, goes directly
    /// to the native clipboard. Never send it in a status event or IPC reply.
    pub(crate) async fn configure_meeting_agent(
        &self,
        controller: &Arc<AppController>,
        action: MeetingAgentAction,
        clipboard: &dyn ow_platform::clipboard::ClipboardPort,
    ) -> Result<MeetingAgentAccess, String> {
        let _change = self.mcp_change.lock().await;
        let settings = controller.core_settings_snapshot();
        let before = self.meeting_agent_access(&settings);
        before.validate(&action)?;
        let start = !before.running && matches!(action, MeetingAgentAction::EnableAndCopy { .. });
        if start {
            self.start_mcp_server(controller, self.mcp_port(&settings))
                .await?;
        }
        if action != MeetingAgentAction::CopyPrompt
            && let Err(err) = controller.commit_core_settings(|current| {
                let mut next = current.clone();
                action.apply(&mut next);
                Ok(next)
            })
        {
            if start {
                self.stop_mcp_server().await;
            }
            return Err(format!("Could not save meeting agent permissions. {err}"));
        }
        let access = self.meeting_agent_access(&controller.core_settings_snapshot());
        if matches!(
            action,
            MeetingAgentAction::CopyPrompt | MeetingAgentAction::EnableAndCopy { .. }
        ) {
            access.validate(&MeetingAgentAction::CopyPrompt)?;
            let machine = ow_remote::wire::local_hostname();
            let id = controller.meeting_engine().active_meeting_id();
            let prompt = {
                let session = self
                    .mcp_server
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let active = session.as_ref().ok_or("The local MCP session stopped.")?;
                let include = matches!(
                    action,
                    MeetingAgentAction::EnableAndCopy {
                        include_connection: true,
                        ..
                    }
                );
                let connection = include.then_some((access.url.as_str(), active.token.as_str()));
                meeting_notes_prompt(&machine, id.as_deref(), connection)
            };
            clipboard
                .write_text(&prompt)
                .map_err(|_| "MCP is ready but the clipboard is unavailable. Try copying again.")?;
        }
        Ok(access)
    }

    async fn start_mcp_server(
        &self,
        controller: &Arc<AppController>,
        port: u16,
    ) -> Result<String, String> {
        {
            let guard = self
                .mcp_server
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(active) = guard.as_ref().filter(|s| !s.server.join.is_finished()) {
                return Ok(format!("http://{}", active.server.addr));
            }
        }
        let token = self.resolve_mcp_token(controller);
        let auth = AuthConfig::loopback(token.clone()).map_err(|e| e.to_string())?;
        // As in OpenWhisper, live tools are listed. Reading live state is on; everything that
        // changes something needs its switch in Settings > API & MCP.
        let mut config = ApiConfig::in_app_mcp(auth, true);
        config.port = port;
        let bind_addr = config.socket_addr();

        let control: Arc<dyn AppControlPort> =
            Arc::new(ControllerAppControl::new(Arc::downgrade(controller)));
        let policy = McpSessionPolicy::full_local();
        let registry = Arc::new(McpToolRegistry::new(
            controller.database().clone(),
            Arc::clone(&control),
            controller.event_bus().clone(),
            policy,
        ));
        // Push events are off until the user turns them on; hooks and this server share them.
        let mcp_events = Some(Arc::clone(&controller.hook_engines().mcp_events));
        let mcp = Arc::new(McpServer::new(registry, Arc::clone(&control), mcp_events));
        let leases = controller.hook_engines().leases.for_listener();

        let state = Arc::new(ApiState {
            config,
            db: controller.database().clone(),
            bus: controller.event_bus().clone(),
            leases: leases.clone(),
            control,
            mcp: Some(mcp),
        });

        let handle = spawn_axum_server(bind_addr, build_router(state)).await?;
        let url = format!("http://{}", handle.addr);
        info!(%url, "Started loopback Live / MCP server");

        let mut guard = self
            .mcp_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = guard.replace(LocalMcp {
            server: handle,
            token,
            leases,
        }) {
            prev.server.stop_now();
        }
        Ok(url)
    }

    async fn stop_mcp_server(&self) {
        let existing = self
            .mcp_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = existing {
            handle.stop().await;
            info!("Stopped loopback Live / MCP server");
        }
    }

    async fn start_remote_host(&self, controller: &Arc<AppController>) -> Result<String, String> {
        if controller.client_only() {
            return Err("Sharing this computer requires the full edition of OpenWhisper.".into());
        }
        {
            let guard = self
                .remote_host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ref existing) = *guard {
                return Ok(self.host_url(existing.port()));
            }
        }

        let settings = controller.core_settings_snapshot();
        let default_remote_port = if settings.remote.remote_host_port == 0 {
            REMOTE_DEFAULT_PORT
        } else {
            settings.remote.remote_host_port
        };
        let port_override = self
            .port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remote_host_port;
        let port = port_override.unwrap_or(default_remote_port);

        let effective_name = settings
            .extra
            .get("remote_host_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::var("COMPUTERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                std::env::var("HOSTNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "OpenWhisper Host".to_owned());

        let data_dir = controller.paths().data_dir.clone();
        let identity = ensure_host_identity(&data_dir, "OpenWhisper", &effective_name)
            .map_err(|e| format!("failed to initialize remote host TLS identity: {e}"))?;

        let sharing_ip = self.sharing_ip;
        let bind_addr = SocketAddr::from((sharing_ip, port));
        let mut config = RemoteHostConfig::new(bind_addr, effective_name.clone(), identity);
        config.engine_updates = self.engine_updates.clone();
        config.registry = self.host_devices(controller);
        config.address_source = Some(Arc::new(move || remote_host_addresses(sharing_ip)));
        config.tailscale = Some(self.tailnet.clone());
        let net = self.tailnet.clone();
        tokio::spawn(async move {
            net.status(false).await;
        });
        config.stats = Some(Arc::new(crate::controller_host::WorkCounter::new(
            controller,
        )));
        config.keep_records = settings.remote.remote_host_keep_records;
        config.allow_model_management = settings.remote.remote_host_model_management;
        config.record_store = Some(Arc::clone(controller.remote_host_record_store()));
        if crate::adapters::media_decoder().is_some() {
            config.file_decode = Some(Arc::new(ow_remote::file_decode::FileDecodeService::new(
                Arc::new(crate::adapters::HostMediaDecoder),
            )));
        }
        config.mcp_session = Some(Arc::clone(controller.peer_mcp_manager()));
        config.ai = Some(Arc::new(HostAi::new(
            Arc::new(crate::host_ai::DesktopAi::new(controller)),
            effective_name.clone(),
        )));
        config.runtime_controller = Some(Arc::new(ControllerRemoteRuntime::new(Arc::downgrade(
            controller,
        ))));
        // A host only runs its own model. Never forward a client's recording to
        // a cloud provider or another computer selected for local dictation.
        let host_speech = controller.speech_router.local_backend();
        let server = RemoteHostServer::start(config, host_speech)
            .await
            .map_err(|e| format!("failed to start remote engine host: {e}"))?;
        let bound_port = server.port();
        let fingerprint = server.fingerprint().to_owned();
        let url = self.host_url(bound_port);
        info!(%url, %fingerprint, "Started Remote Engine TLS host");

        // Watch incoming SAS pairing approvals on the host and push `"remote:pair_approval_request"`
        // events immediately to the UI.
        let approval_mgr = server.approval_pairing();
        let ctrl_weak = Arc::downgrade(controller);
        let watcher = tokio::spawn(async move {
            let mut last_emitted_id: Option<String> = None;
            let mut interval = tokio::time::interval(Duration::from_millis(25));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(ctrl) = ctrl_weak.upgrade() else {
                    break;
                };
                if ctrl.is_shutting_down() {
                    break;
                }
                match approval_mgr.pending_request() {
                    Some(req) => {
                        if last_emitted_id.as_deref() != Some(req.id.as_str()) {
                            last_emitted_id = Some(req.id.clone());
                            let rem_secs = req
                                .expires_at
                                .saturating_duration_since(std::time::Instant::now())
                                .as_secs();
                            let expires_at = (Utc::now()
                                + chrono::Duration::seconds(rem_secs as i64))
                            .to_rfc3339();
                            let payload = RemotePendingApproval {
                                request_id: req.id,
                                client_name: req.name,
                                client_address: req.address,
                                sas_code: req.formatted_sas,
                                expires_at,
                            };
                            ctrl.emit_ui_event(
                                "remote:pair_approval_request",
                                serde_json::to_value(&payload).unwrap_or(Value::Null),
                            );
                        }
                    }
                    None => {
                        last_emitted_id = None;
                    }
                }
            }
        });
        {
            let mut w_guard = self
                .approval_watcher
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(old_w) = w_guard.replace(watcher) {
                old_w.abort();
            }
        }

        // Start UDP `OWHISPER?1` discovery responder (skip fixed-port collision in ephemeral tests).
        // Python always searches on 47821, even for a custom engine port.
        let discovery_port = port_override
            .map(|_| bound_port)
            .unwrap_or(REMOTE_DEFAULT_PORT);
        let udp_bind = SocketAddr::from((sharing_ip, discovery_port));
        let discovery_engine = server.discovery_engine_source();
        let disco_name = effective_name;
        let disco_fp = fingerprint;
        let responder = DiscoveryResponder::start(
            udp_bind,
            Arc::new(move || DiscoveryHostInfo {
                name: disco_name.clone(),
                port: bound_port,
                fingerprint: disco_fp.clone(),
                approval: true,
                engine: discovery_engine(),
            }),
        )
        .await;
        match responder {
            Ok(resp) => {
                let prev_resp = {
                    let mut guard = self
                        .discovery_responder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.replace(resp)
                };
                if let Some(old) = prev_resp {
                    old.stop().await;
                }
            }
            Err(err) => {
                warn!("Remote Engine UDP OWHISPER?1 discovery responder unavailable: {err}");
            }
        }

        let prev = {
            let mut guard = self
                .remote_host
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.replace(server)
        };
        // Read the current preference after startup, including changes made while binding.
        self.set_remote_host_tailscale_trust(
            controller
                .core_settings_snapshot()
                .remote
                .remote_host_tailscale_trust,
        );
        if let Some(old) = prev {
            old.stop().await;
        }
        Ok(url)
    }

    async fn stop_remote_host(&self) {
        self.close_invite();
        if let Some(w) = self
            .approval_watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            w.abort();
        }
        let existing_disco = self
            .discovery_responder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(resp) = existing_disco {
            resp.stop().await;
        }
        let existing = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(srv) = existing {
            srv.stop().await;
            info!("Stopped Remote Engine TLS host");
        }
    }

    /// Ensure the embedded Meeting Dashboard `axum` server is running and return Host/Guest URLs.
    pub async fn ensure_meeting_dashboard(
        &self,
        controller: &Arc<AppController>,
    ) -> Result<MeetingDashboardLinks, String> {
        let settings = controller.core_settings_snapshot();
        let bind = settings.meetings.meeting_server_bind;
        let port = self
            .port_overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .meeting_dashboard_port
            .unwrap_or(settings.meetings.meeting_server_port);
        {
            let guard = self
                .meeting_dashboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ref h) = *guard
                && h.bind == bind
                && h.requested_port == port
            {
                let base = h.server.base_url();
                let host_url = h
                    .server
                    .host_url()
                    .unwrap_or_else(|| format!("{base}/m/{}", h.fallback_tokens.host));
                let guest_url = h
                    .server
                    .guest_url()
                    .unwrap_or_else(|| format!("{base}/m/{}", h.fallback_tokens.guest));
                return Ok(MeetingDashboardLinks {
                    host_url,
                    guest_url,
                });
            }
        }

        // A previous archive listener may still be using the LAN interface
        // or the selected port. Retire it before changing the bind address.
        self.stop_meeting_dashboard().await;
        let bind_ip = match bind {
            MeetingServerBind::Lan => self.sharing_ip.to_string(),
            MeetingServerBind::Localhost => "127.0.0.1".to_owned(),
        };

        let fallback_tokens = TokenPair {
            host: format!("host-{}", Uuid::new_v4().simple()),
            guest: format!("guest-{}", Uuid::new_v4().simple()),
        };

        let engine = Arc::clone(controller.meeting_engine());
        let hub = Arc::new(WsHub::new(Arc::clone(&engine), ""));
        let state = Arc::new(DashboardState {
            controls: Some(Arc::new(DesktopMeetingControls(Arc::downgrade(controller)))),
            engine: Arc::clone(&engine),
            repo: Arc::clone(controller.meetings_repo()),
            hub,
            refinalize: Arc::clone(controller.refinalize_coordinator()),
            consent_gate: Arc::clone(controller.meeting_consent_gate()),
            spool_root: controller.save_folders().meetings,
            dist_dir: None, // Serves EMBEDDED_DASHBOARD_HTML on GET /m/{token}!
            base_url: Mutex::new(String::new()),
            settings,
            rerun_core_factory: controller.build_dashboard_rerun_factory(),
            // DesktopMeetingControls resolves these per request. The static
            // hooks are only for standalone dashboards without a controller.
            insights_destination: None,
            fast_judge: None,
            report_runner: None,
            read_sources: None,
            fallback_tokens: Some(fallback_tokens.clone()),
        });

        let config = DashboardServerConfig { bind_ip, port };
        let server = DashboardServer::start(config, state)
            .await
            .map_err(|e| format!("failed to start Meeting Dashboard server: {e}"))?;

        let base = server.base_url();
        let host_url = server
            .host_url()
            .unwrap_or_else(|| format!("{base}/m/{}", fallback_tokens.host));
        let guest_url = server
            .guest_url()
            .unwrap_or_else(|| format!("{base}/m/{}", fallback_tokens.guest));

        info!("Started embedded Meeting Dashboard server");

        let prev = {
            let mut guard = self
                .meeting_dashboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.replace(DashboardHandle {
                server,
                fallback_tokens,
                bind,
                requested_port: port,
            })
        };
        if let Some(old) = prev {
            old.server.stop().await;
        }

        Ok(MeetingDashboardLinks {
            host_url,
            guest_url,
        })
    }

    pub(crate) async fn stop_meeting_dashboard(&self) {
        let existing = self
            .meeting_dashboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(h) = existing {
            h.server.stop().await;
            info!("Stopped embedded Meeting Dashboard server");
        }
    }

    /// Synchronously stop and await all running background servers (called in `shutdown()`).
    pub fn stop_all_sync(&self) {
        if let Some(w) = self
            .approval_watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            w.abort();
        }
        let history_api = self
            .history_api
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let mcp_server = self
            .mcp_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let discovery_responder = self
            .discovery_responder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let remote_host = self
            .remote_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let meeting_dashboard = self
            .meeting_dashboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();

        if history_api.is_none()
            && mcp_server.is_none()
            && discovery_responder.is_none()
            && remote_host.is_none()
            && meeting_dashboard.is_none()
        {
            return;
        }

        let stop_fut = async move {
            if let Some(h) = history_api {
                h.stop_graceful().await;
            }
            if let Some(h) = mcp_server {
                h.stop().await;
            }
            if let Some(resp) = discovery_responder {
                let _ = tokio::time::timeout(Duration::from_secs(2), resp.stop()).await;
            }
            if let Some(srv) = remote_host {
                let _ = tokio::time::timeout(Duration::from_secs(2), srv.stop()).await;
            }
            if let Some(dash) = meeting_dashboard {
                let _ = tokio::time::timeout(Duration::from_secs(2), dash.server.stop()).await;
            }
        };

        let _ = crate::controller::run_future_sync(stop_fut);
    }

    fn resolve_mcp_token(&self, controller: &AppController) -> String {
        // Keep Python's channel token and the standalone History token untouched.
        // A locked credential store falls back to a private, temporary session.
        const KEY: &str = "OPENWHISPER_RUST_MCP_TOKEN";
        let store = controller.credential_store();
        let service = AppIdentity::openwhisper().credential_service;
        if let Ok(token) = std::env::var("OPENWHISPER_API_TOKEN")
            && token.len() >= 32
        {
            return token;
        }
        match store.get(service, KEY) {
            Ok(Some(value)) => return value,
            Ok(None) => {}
            Err(_) => return self.session_api_token.clone(),
        }
        if let Ok(Some(value)) = store.get(service, "OPENWHISPER_API_TOKEN")
            && value.len() >= 32
        {
            return value;
        }
        if store.set(service, KEY, &self.session_api_token).is_err() {
            tracing::warn!(
                "Credential storage is unavailable. MCP access is limited to this session."
            );
        }
        self.session_api_token.clone()
    }

    fn resolve_api_token(&self, controller: &AppController) -> String {
        if let Ok(env_tok) = std::env::var("OPENWHISPER_API_TOKEN")
            && env_tok.len() >= 32
        {
            return env_tok;
        }
        let service = AppIdentity::openwhisper().credential_service;
        if let Ok(Some(stored)) = controller
            .credential_store()
            .get(service, "OPENWHISPER_API_TOKEN")
            && stored.len() >= 32
        {
            return stored;
        }
        self.session_api_token.clone()
    }
}

async fn spawn_axum_server(
    addr: SocketAddr,
    router: axum::Router,
) -> Result<AxumServerHandle, String> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|err| format!("failed to bind {addr}: {err}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|err| format!("failed to read local address: {err}"))?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    Ok(AxumServerHandle {
        addr: local_addr,
        shutdown_tx: Some(shutdown_tx),
        join,
    })
}

// ---------------------------------------------------------------------------
// AppControlPort bridge for Live API & MCP Server
// ---------------------------------------------------------------------------

struct ControllerAppControl {
    controller: Weak<AppController>,
}

impl ControllerAppControl {
    fn require_action(ctrl: &AppController, id: &str) -> Result<(), AppControlError> {
        use ow_automation::permissions::Permission;
        let settings = ctrl.core_settings_snapshot();
        crate::mcp_app_tools::allow(&settings, Permission::RunActions)?;
        let action = ctrl
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == id && a.enabled)
            .ok_or_else(|| AppControlError::NotFound("That action was not found.".into()))?;
        if !ow_automation::actions::runtime::program_words_allowed(&action.to_action(), &settings) {
            crate::mcp_app_tools::allow(&settings, Permission::AgentPrompts)?;
        }
        Ok(())
    }

    fn new(controller: Weak<AppController>) -> Self {
        Self { controller }
    }

    fn upgrade(&self) -> Result<Arc<AppController>, AppControlError> {
        self.controller
            .upgrade()
            .ok_or_else(|| AppControlError::Unavailable("OpenWhisper controller shut down".into()))
    }
}

impl AppControlPort for ControllerAppControl {
    fn live_state(&self) -> Result<LiveState, AppControlError> {
        let ctrl = self.upgrade()?;
        let state = ctrl.get_dictation_state();
        let (job_id, action_id) = ctrl.recording_identifiers();
        Ok(LiveState {
            recording: state == DictationState::Recording,
            busy: !matches!(state, DictationState::Idle),
            meeting: ctrl.meeting_engine().is_active(),
            mode: (state != DictationState::Idle).then(|| {
                if action_id.is_some() {
                    "action"
                } else {
                    "dictation"
                }
                .to_owned()
            }),
            action_id,
            job_id,
            version: ow_core::AppInfo::current().version,
        })
    }

    fn list_actions(
        &self,
    ) -> Result<Vec<ow_automation::actions::catalog::PublicAction>, AppControlError> {
        let ctrl = self.upgrade()?;
        let mut actions: Vec<_> = ctrl
            .list_automation_actions()
            .into_iter()
            .filter(|item| item.enabled)
            .map(|item| item.to_action().public_view())
            .collect();
        actions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(actions)
    }

    fn run_action(
        &self,
        action_id: &str,
        text: &str,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        let ctrl = self.upgrade()?;
        Self::require_action(&ctrl, action_id)?;
        ctrl.run_program_action(action_id, text, source)
            .map_err(|err| AppControlError::Refused(err.to_string()))
    }

    fn call_app_tool(
        &self,
        name: &str,
        args: &serde_json::Map<String, Value>,
    ) -> Result<Value, AppControlError> {
        crate::mcp_app_tools::call(&self.upgrade()?, name, args)
    }

    fn start_dictation(
        &self,
        action_id: Option<&str>,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        use ow_automation::api::control::DictationTarget;
        self.start_targeted_dictation(
            action_id.map_or(DictationTarget::Plain, DictationTarget::Action),
            source,
        )
    }

    fn start_targeted_dictation(
        &self,
        target: ow_automation::api::control::DictationTarget<'_>,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        use ow_automation::api::control::DictationTarget;
        let ctrl = self.upgrade()?;
        if ctrl.meeting_engine().is_active() {
            return Err(AppControlError::Busy(
                "Meeting Mode is active. End the meeting first.".into(),
            ));
        }
        match target {
            DictationTarget::Action(id) => {
                Self::require_action(&ctrl, id)?;
                ctrl.start_action_dictation_from(id, source)
            }
            DictationTarget::Plain => ctrl.start_dictation_from(source),
            DictationTarget::Profile(id) => ctrl.start_profile_dictation_from(id, source),
            DictationTarget::Route => {
                crate::mcp_app_tools::allow(
                    &ctrl.core_settings_snapshot(),
                    ow_automation::permissions::Permission::RunActions,
                )?;
                ctrl.start_route_by_voice_from(source)
            }
        }
        .map_err(|e| match e {
            crate::controller::ControllerError::NotFound(message) => {
                AppControlError::NotFound(message)
            }
            crate::controller::ControllerError::Busy(message) => AppControlError::Busy(message),
            other => AppControlError::Refused(other.to_string()),
        })?;
        ctrl.recording_identifiers()
            .0
            .ok_or_else(|| AppControlError::Refused("The recording has already ended.".into()))
    }

    fn stop_dictation(&self) -> Result<(), AppControlError> {
        let ctrl = self.upgrade()?;
        std::thread::spawn(move || {
            let _ = ctrl.stop_dictation();
        });
        Ok(())
    }

    fn cancel(&self) -> Result<(), AppControlError> {
        let ctrl = self.upgrade()?;
        ctrl.cancel_dictation()
            .map_err(|e| AppControlError::Busy(e.to_string()))?;
        Ok(())
    }

    fn notify(&self, text: &str, title: Option<&str>) -> Result<(), AppControlError> {
        let ctrl = self.upgrade()?;
        let message = match title {
            Some(t) if !t.trim().is_empty() => format!("{t}: {text}"),
            _ => text.to_owned(),
        };
        ctrl.emit_ui_event(
            "toast",
            json!({
                "message": message,
                "tone": "info",
            }),
        );
        Ok(())
    }

    fn get_settings(&self) -> AppSettings {
        self.controller
            .upgrade()
            .map(|c| {
                let mut settings = c.core_settings_snapshot();
                settings.automation.mcp_enabled = c.servers().mcp_running_probe()();
                settings.appearance.ui_theme =
                    ow_platform::desktop_theme::effective(&settings.appearance);
                settings
            })
            .unwrap_or_default()
    }

    fn update_settings(
        &self,
        changes: &BTreeMap<String, Value>,
    ) -> Result<(AppSettings, AppSettings), AppControlError> {
        let ctrl = self.upgrade()?;
        let (mut before, mut after) = ctrl
            .apply_raw_settings_changes(changes)
            .map_err(|e| AppControlError::Refused(e.to_string()))?;
        for snapshot in [&mut before, &mut after] {
            snapshot.appearance.ui_theme =
                ow_platform::desktop_theme::effective(&snapshot.appearance);
        }
        Ok((before, after))
    }
}

// ---------------------------------------------------------------------------
// Real Loopback HTTP McpServer Listener for PeerMcpSessionManager (`a17-paired-mcp`)
// ---------------------------------------------------------------------------

struct PeerMcpAppControl;

impl AppControlPort for PeerMcpAppControl {
    fn live_state(&self) -> Result<LiveState, AppControlError> {
        Ok(LiveState {
            recording: false,
            busy: false,
            meeting: false,
            mode: None,
            action_id: None,
            job_id: None,
            version: ow_core::AppInfo::current().version,
        })
    }

    fn list_actions(&self) -> Result<Vec<PublicAction>, AppControlError> {
        Ok(Vec::new())
    }

    fn run_action(
        &self,
        _action_id: &str,
        _text: &str,
        _source: JobSource,
    ) -> Result<String, AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }

    fn start_dictation(
        &self,
        _action_id: Option<&str>,
        _source: JobSource,
    ) -> Result<String, AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }

    fn stop_dictation(&self) -> Result<(), AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }

    fn cancel(&self) -> Result<(), AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }

    fn notify(&self, _text: &str, _title: Option<&str>) -> Result<(), AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }

    fn get_settings(&self) -> AppSettings {
        AppSettings::default()
    }

    fn update_settings(
        &self,
        _changes: &BTreeMap<String, Value>,
    ) -> Result<(AppSettings, AppSettings), AppControlError> {
        Err(AppControlError::Refused(
            "Paired MCP sessions are read-only.".to_owned(),
        ))
    }
}

struct LoopbackMcpState {
    handle: Option<AxumServerHandle>,
    token: Option<String>,
    bound_port: u16,
}

/// Real loopback HTTP [`McpServer`] listener wired into [`ow_remote::mcp_session::PeerMcpSessionManager`].
///
/// Serves strictly saved-content read-only MCP tools on `127.0.0.1` with a freshly rotated
/// host-only bearer token (`a17-paired-mcp`).
pub struct LoopbackMcpListener {
    db: Database,
    bus: EventBus,
    preferred_port: u16,
    state: Mutex<LoopbackMcpState>,
}

impl LoopbackMcpListener {
    #[must_use]
    pub fn new(db: Database, bus: EventBus, preferred_port: u16) -> Self {
        Self {
            db,
            bus,
            preferred_port,
            state: Mutex::new(LoopbackMcpState {
                handle: None,
                token: None,
                bound_port: preferred_port,
            }),
        }
    }
}

impl Drop for LoopbackMcpListener {
    fn drop(&mut self) {
        self.stop();
    }
}

impl McpListenerPort for LoopbackMcpListener {
    fn start(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = st.handle.take() {
            prev.stop_now();
        }

        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let Ok(auth) = AuthConfig::loopback(token.clone()) else {
            return;
        };

        let bind_port = self.preferred_port;
        let std_listener = std::net::TcpListener::bind(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            bind_port,
        ))
        .or_else(|_| {
            std::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        });
        let Ok(std_listener) = std_listener else {
            warn!("Peer MCP loopback listener failed to bind on 127.0.0.1");
            return;
        };
        let Ok(local_addr) = std_listener.local_addr() else {
            return;
        };
        if std_listener.set_nonblocking(true).is_err() {
            return;
        }

        let mut config = ApiConfig::in_app_mcp(auth, false);
        config.port = local_addr.port();
        let control: Arc<dyn AppControlPort> = Arc::new(PeerMcpAppControl);
        let policy = McpSessionPolicy::read_only_saved();
        let registry = Arc::new(McpToolRegistry::new(
            self.db.clone(),
            Arc::clone(&control),
            self.bus.clone(),
            policy,
        ));
        let mcp = Arc::new(McpServer::new(registry, Arc::clone(&control), None));
        let api_state = Arc::new(ApiState {
            config,
            db: self.db.clone(),
            bus: self.bus.clone(),
            leases: FilterLeaseRegistry::default(),
            control,
            mcp: Some(mcp),
        });
        let router = build_router(api_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let spawn_result = if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
            let _enter = rt_handle.enter();
            TcpListener::from_std(std_listener).ok().map(|listener| {
                rt_handle.spawn(async move {
                    let _ = axum::serve(listener, router)
                        .with_graceful_shutdown(async move {
                            let _ = shutdown_rx.await;
                        })
                        .await;
                })
            })
        } else {
            None
        };

        st.bound_port = local_addr.port();
        st.token = Some(token);
        if let Some(join) = spawn_result {
            st.handle = Some(AxumServerHandle {
                addr: local_addr,
                shutdown_tx: Some(shutdown_tx),
                join,
            });
            info!(
                port = local_addr.port(),
                "Started paired peer read-only MCP listener"
            );
        } else {
            warn!(
                port = local_addr.port(),
                "Tokio runtime unavailable while starting paired peer MCP listener"
            );
        }
    }

    fn stop(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handle) = st.handle.take() {
            handle.stop_now();
            info!(
                port = st.bound_port,
                "Stopped paired peer read-only MCP listener"
            );
        }
        st.token = None;
    }

    fn status(&self) -> Value {
        let st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = st.token.is_some();
        json!({
            "state": if running { "running" } else { "stopped" },
            "port": st.bound_port,
        })
    }

    fn local_token(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .token
            .clone()
    }
}

// ---------------------------------------------------------------------------
// Real RemoteHostRuntimeController wired to AppController
// ---------------------------------------------------------------------------

struct ControllerRemoteRuntime {
    controller: Weak<AppController>,
    switching: Mutex<()>,
}

impl ControllerRemoteRuntime {
    fn new(controller: Weak<AppController>) -> Self {
        Self {
            controller,
            switching: Mutex::new(()),
        }
    }

    fn upgrade(&self) -> Result<Arc<AppController>, RemoteError> {
        self.controller
            .upgrade()
            .ok_or_else(|| RemoteError::Protocol("OpenWhisper host controller shut down".into()))
    }
}

impl RemoteHostRuntimeController for ControllerRemoteRuntime {
    fn snapshot(
        &self,
        model: &str,
        active: Option<&str>,
    ) -> Option<ow_remote::controls::HostSnapshot> {
        let ctrl = self.upgrade().ok()?;
        let inventory = ctrl.model_inventory().ok()?;
        Some(ow_remote::controls::HostSnapshot {
            models: inventory.available(),
            runtime: ctrl.host_runtime(&inventory, model, active),
        })
    }

    fn configure_runtime(
        &self,
        family: &str,
        model: &str,
        changes: &ow_remote::controls::Changes,
    ) -> Result<Value, RemoteError> {
        let _guard = self.switching.try_lock().map_err(|_| {
            RemoteError::InvalidInput(
                "The host is changing its runtime. Try again in a moment.".into(),
            )
        })?;
        self.upgrade()?
            .configure_host_runtime(family, model, changes)?;
        Ok(json!({}))
    }

    fn select_model(
        &self,
        family: &str,
        model: &str,
        device: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let _guard = self.switching.try_lock().map_err(|_| {
            RemoteError::InvalidInput(
                "The host is changing its engine. Try again in a moment.".into(),
            )
        })?;
        let ctrl = self.upgrade()?;
        let inventory = ctrl.model_inventory()?;
        let selected = inventory.model(family, model)?.select_device(device)?;
        ctrl.update_settings(UiAppSettingsPatch {
            selected_backend: Some(family.into()),
            selected_model_id: Some(model.into()),
            compute_device: Some(selected.into()),
            ..Default::default()
        })
        .map_err(|err| match err {
            crate::controller::ControllerError::Busy(_) => RemoteError::InvalidInput(
                "Finish recording on the host before switching models.".into(),
            ),
            _ => RemoteError::InvalidInput(
                "The host could not switch models. Check its speech settings.".into(),
            ),
        })?;
        let info = ctrl.speech_router.local_backend().runtime_info();
        if info.state != ow_engine::backend::ReadyState::Ready
            || info.model_key.as_deref() != Some(model)
        {
            return Err(RemoteError::InvalidInput(
                "The host could not load the requested model. Check its runtime and device.".into(),
            ));
        }
        Ok(json!({ "family": family, "model": model, "device": selected }))
    }

    fn list_models_catalog(&self) -> Result<Value, RemoteError> {
        let ctrl = self.upgrade()?;
        let inventory = ctrl.model_inventory()?;
        let mut catalog = inventory.catalog(&ctrl.model_jobs);
        let info = ctrl.speech_router.local_backend().runtime_info();
        catalog["runtime"] = ctrl.host_runtime(
            &inventory,
            info.model_key.as_deref().unwrap_or_default(),
            info.active_device.map(|d| d.label()),
        );
        Ok(catalog)
    }

    fn download_model(&self, family: &str, model: &str) -> Result<Value, RemoteError> {
        self.upgrade()?.start_model_transfer(family, model, None)
    }

    fn install_runtime(
        &self,
        family: &str,
        model: &str,
        device: &str,
    ) -> Result<Value, RemoteError> {
        self.upgrade()?
            .start_model_transfer(family, model, Some(device))
    }
}
