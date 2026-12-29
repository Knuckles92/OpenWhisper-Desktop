//! Time-limited (15-minute) read-only host MCP session grant manager (`a17-paired-mcp`,
//! `a17-host-mcp-link`, `a20-host-mcp-read-only`).
//!
//! A host grants at most one paired computer a 15-minute read-only local loopback MCP listener
//! on port [`PEER_MCP_PORT`] (`8768`). Its bearer token is strictly host-local and is NEVER
//! returned in any response sent to the paired peer.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde_json::{Value, json};

use crate::history::{MonotonicClock, SystemMonotonicClock};

/// Fixed local loopback port used for a peer-granted read-only MCP session (`a17-paired-mcp`).
pub const PEER_MCP_PORT: u16 = 8768;

/// Maximum lifetime of a host MCP session grant (15 minutes).
pub const PEER_MCP_TTL: Duration = Duration::from_secs(15 * 60);

/// Local read-only loopback MCP listener controlled by [`PeerMcpSessionManager`].
pub trait McpListenerPort: Send + Sync {
    /// Starts the local loopback read-only MCP listener and rotates its session token.
    fn start(&self);

    /// Stops the local loopback read-only MCP listener and invalidates its token.
    fn stop(&self);

    /// Returns local listener status (e.g. `{"state": "running" | "stopped", "port": 8768}`).
    fn status(&self) -> Value;

    /// Returns the host-only bearer token for the active listener (never sent over the network).
    fn local_token(&self) -> Option<String>;
}

/// Deterministic in-memory [`McpListenerPort`] for tests and headless verification.
#[derive(Debug, Default)]
pub struct FakeMcpListener {
    inner: Mutex<FakeListenerState>,
}

#[derive(Debug, Default)]
struct FakeListenerState {
    running: bool,
    token: Option<String>,
    starts: usize,
    stops: usize,
}

impl FakeMcpListener {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
    }

    #[must_use]
    pub fn start_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .starts
    }

    #[must_use]
    pub fn stop_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stops
    }
}

impl McpListenerPort for FakeMcpListener {
    fn start(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut raw = [0u8; 24];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        guard.running = true;
        guard.token = Some(URL_SAFE_NO_PAD.encode(raw));
        guard.starts += 1;
    }

    fn stop(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.running = false;
        guard.token = None;
        guard.stops += 1;
    }

    fn status(&self) -> Value {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        json!({
            "state": if guard.running { "running" } else { "stopped" },
            "port": PEER_MCP_PORT,
            "read_only": true,
            "loopback_only": true,
        })
    }

    fn local_token(&self) -> Option<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.running.then(|| guard.token.clone()).flatten()
    }
}

/// Snapshot of an active MCP session grant on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerMcpGrantInfo {
    pub device_id: String,
    pub connection_id: Option<String>,
    pub remaining: Duration,
}

/// Coded error returned by [`PeerMcpSessionManager::request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSessionError {
    pub code: &'static str,
    pub message: String,
}

struct McpGrantState {
    peer_device_id: Option<String>,
    connection_id: Option<String>,
    expires_at: Option<Instant>,
}

/// Manages the single 15-minute read-only host MCP grant (`a17-paired-mcp`, `a20-host-mcp-read-only`).
pub struct PeerMcpSessionManager {
    listener: Arc<dyn McpListenerPort>,
    clock: Arc<dyn MonotonicClock>,
    ttl: Duration,
    state: Mutex<McpGrantState>,
}

impl PeerMcpSessionManager {
    /// Creates a manager with the standard 15-minute TTL and system clock.
    #[must_use]
    pub fn new(listener: Arc<dyn McpListenerPort>) -> Self {
        Self::with_clock(listener, Arc::new(SystemMonotonicClock), PEER_MCP_TTL)
    }

    /// Creates a manager with an injected monotonic clock and TTL (for deterministic expiry tests).
    #[must_use]
    pub fn with_clock(
        listener: Arc<dyn McpListenerPort>,
        clock: Arc<dyn MonotonicClock>,
        ttl: Duration,
    ) -> Self {
        Self {
            listener,
            clock,
            ttl,
            state: Mutex::new(McpGrantState {
                peer_device_id: None,
                connection_id: None,
                expires_at: None,
            }),
        }
    }

    /// Exact refusal sentence required by `a17-paired-mcp` when a peer lacks a session grant.
    #[must_use]
    pub fn refusal_message(host_name: &str) -> String {
        format!(
            "{host_name} hasn't granted this computer MCP control. Turn on \"Grant session MCP control to one paired computer\" in Settings \u{2192} Remote engine there and choose this computer."
        )
    }

    /// Grants `device_id` a 15-minute read-only MCP session. Returns `false` if `device_id` is
    /// empty or another unexpired grant is already active.
    pub fn grant(&self, device_id: impl Into<String>) -> bool {
        let device_id = device_id.into();
        if device_id.is_empty() {
            return false;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);
        if guard.peer_device_id.is_some() {
            return false;
        }
        guard.peer_device_id = Some(device_id);
        guard.connection_id = None;
        guard.expires_at = Some(self.clock.now() + self.ttl);
        true
    }

    /// Returns `true` if `device_id` currently holds an unexpired grant.
    #[must_use]
    pub fn allowed(&self, device_id: &str) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);
        guard.peer_device_id.as_deref() == Some(device_id)
    }

    /// Returns the active grant snapshot if unexpired.
    #[must_use]
    pub fn active_grant(&self) -> Option<PeerMcpGrantInfo> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);
        let device_id = guard.peer_device_id.clone()?;
        let expires_at = guard.expires_at?;
        let now = self.clock.now();
        Some(PeerMcpGrantInfo {
            device_id,
            connection_id: guard.connection_id.clone(),
            remaining: expires_at.saturating_duration_since(now),
        })
    }

    /// Immediately revokes any active grant and stops the local loopback listener if running.
    pub fn revoke(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.revoke_locked(&mut guard);
    }

    /// Revokes the grant and stops the listener if `connection_id` owns the active session.
    pub fn disconnect(&self, connection_id: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.connection_id.as_deref() == Some(connection_id) {
            self.revoke_locked(&mut guard);
        }
    }

    /// Handles a peer's `mcp_state` or `mcp_configure` request.
    ///
    /// Security invariants enforced here:
    /// - Rejects peers without an active unexpired grant.
    /// - `mcp_state` returns ONLY `{"state", "port": 8768, "tailscale": false}` — never the token.
    /// - `mcp_configure` accepts ONLY `{"enabled": bool}` — rejects port, Tailscale, write-grant,
    ///   or any other host MCP configuration change.
    pub fn request(
        &self,
        operation: &str,
        header: &Value,
        device_id: &str,
        connection_id: &str,
    ) -> Result<Value, McpSessionError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);

        if guard.peer_device_id.as_deref() != Some(device_id) {
            return Err(McpSessionError {
                code: "forbidden",
                message: "The host has not granted this computer MCP control.".to_owned(),
            });
        }

        let public_state = || {
            let status = self.listener.status();
            let state = status
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("stopped");
            json!({
                "state": state,
                "port": PEER_MCP_PORT,
                "tailscale": false,
            })
        };

        if operation == "mcp_state" {
            return Ok(public_state());
        }

        let Some(settings) = header.get("settings").and_then(Value::as_object) else {
            return Err(McpSessionError {
                code: "bad_request",
                message: "This grant only controls the fixed loopback session.".to_owned(),
            });
        };
        if operation != "mcp_configure"
            || settings.len() != 1
            || !settings.contains_key("enabled")
            || !settings["enabled"].is_boolean()
        {
            return Err(McpSessionError {
                code: "bad_request",
                message: "This grant only controls the fixed loopback session.".to_owned(),
            });
        }

        if let Some(bound_conn) = guard.connection_id.as_deref()
            && bound_conn != connection_id
        {
            return Err(McpSessionError {
                code: "forbidden",
                message: "The MCP grant belongs to a different connection.".to_owned(),
            });
        }

        let enable = settings["enabled"].as_bool().unwrap_or(false);
        if enable {
            if guard.connection_id.is_none() {
                if connection_id.is_empty() {
                    return Err(McpSessionError {
                        code: "forbidden",
                        message: "This request has no authenticated connection.".to_owned(),
                    });
                }
                self.listener.start();
                guard.connection_id = Some(connection_id.to_owned());
            }
        } else {
            self.revoke_locked(&mut guard);
        }

        Ok(public_state())
    }

    /// Host-only status view (for local UI/settings on the host).
    #[must_use]
    pub fn local_status(&self) -> Value {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);
        self.listener.status()
    }

    /// Host-only bearer token accessor. Returns `None` unless the session is active and unexpired.
    /// This token must NEVER be sent in any wire response to a paired peer.
    #[must_use]
    pub fn local_token(&self) -> Option<String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.sweep_expired_locked(&mut guard);
        guard.connection_id.as_ref()?;
        self.listener.local_token()
    }

    fn sweep_expired_locked(&self, guard: &mut McpGrantState) {
        if let Some(expires_at) = guard.expires_at
            && self.clock.now() >= expires_at
        {
            self.revoke_locked(guard);
        }
    }

    fn revoke_locked(&self, guard: &mut McpGrantState) {
        guard.peer_device_id = None;
        guard.expires_at = None;
        if guard.connection_id.take().is_some() {
            self.listener.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::FakeMonotonicClock;

    #[test]
    fn mcp_grant_omits_token_from_peer_blocks_config_changes_and_expires_after_15_min() {
        let listener = Arc::new(FakeMcpListener::new());
        let clock = Arc::new(FakeMonotonicClock::new());
        let mgr = PeerMcpSessionManager::with_clock(listener.clone(), clock.clone(), PEER_MCP_TTL);

        // No grant yet -> forbidden.
        assert!(!mgr.allowed("dev1"));
        assert!(mgr.local_token().is_none());
        let err = mgr
            .request("mcp_state", &json!({"op": "mcp_state"}), "dev1", "c1")
            .unwrap_err();
        assert_eq!(err.code, "forbidden");

        // Grant dev1; a concurrent second grant is refused.
        assert!(mgr.grant("dev1"));
        assert!(!mgr.grant("dev2"));
        assert!(mgr.allowed("dev1"));

        // Peer cannot change port, tailscale, or write grants.
        let bad_cfg = mgr
            .request(
                "mcp_configure",
                &json!({"op": "mcp_configure", "settings": {"enabled": true, "port": 9999}}),
                "dev1",
                "c1",
            )
            .unwrap_err();
        assert_eq!(bad_cfg.code, "bad_request");

        // Enabling starts the fixed loopback listener; peer reply omits bearer token.
        let started = mgr
            .request(
                "mcp_configure",
                &json!({"op": "mcp_configure", "settings": {"enabled": true}}),
                "dev1",
                "c1",
            )
            .expect("enable");
        assert_eq!(started["state"], "running");
        assert_eq!(started["port"], PEER_MCP_PORT);
        assert_eq!(started["tailscale"], false);
        assert!(started.get("token").is_none());
        assert!(started.get("bearer_token").is_none());

        // Host can read local token; another connection cannot hijack the grant.
        let host_token = mgr.local_token().expect("host-only token");
        assert!(!host_token.is_empty());
        assert!(!started.to_string().contains(&host_token));
        let hijack = mgr
            .request(
                "mcp_configure",
                &json!({"op": "mcp_configure", "settings": {"enabled": false}}),
                "dev1",
                "c2",
            )
            .unwrap_err();
        assert_eq!(hijack.code, "forbidden");

        // Advance clock past 15 minutes -> expired, listener stopped, token cleared.
        clock.advance(Duration::from_secs(15 * 60 + 1));
        assert!(!mgr.allowed("dev1"));
        assert!(!listener.is_running());
        assert!(mgr.local_token().is_none());
        assert_eq!(listener.stop_count(), 1);
    }
}
