//! Time-limited (15-minute) read-only peer history sessions (`a17-direct-history`,
//! `a20-peer-history-session`) and direct-history broker over `purpose: "history"` WebSockets.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::RemoteError;
use crate::pairing::DeviceRegistry;

/// Maximum lifetime of an explicitly opened read-only peer history session (15 minutes).
pub const PEER_HISTORY_TTL: Duration = Duration::from_secs(15 * 60);

/// Maximum number of latest local dictations exposed during a peer history session (`a17-direct-history`).
pub const PEER_HISTORY_MAX_DICTATIONS: usize = 20;

/// Maximum number of concurrent in-flight history queries per connected peer.
pub const MAX_PENDING_HISTORY_QUERIES: usize = 8;

/// Default timeout for a single direct-history query (5 seconds).
pub const HISTORY_QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Injectable monotonic clock so 15-minute session expiry can be tested deterministically.
pub trait MonotonicClock: Send + Sync {
    fn now(&self) -> Instant;
}

/// System monotonic clock backed by [`Instant::now`].
#[derive(Debug, Default)]
pub struct SystemMonotonicClock;

impl MonotonicClock for SystemMonotonicClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Deterministic manual clock for testing 15-minute session expiry without sleeping.
#[derive(Debug)]
pub struct FakeMonotonicClock {
    now: Mutex<Instant>,
}

impl Default for FakeMonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeMonotonicClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            now: Mutex::new(Instant::now()),
        }
    }

    /// Advances the fake clock by `delta`.
    pub fn advance(&self, delta: Duration) {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard += delta;
    }
}

impl MonotonicClock for FakeMonotonicClock {
    fn now(&self) -> Instant {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Summary of one local dictation exposed through a read-only peer history session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerHistoryDictation {
    pub id: String,
    pub text: String,
    pub timestamp: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Metadata-only summary of one local meeting exposed through a read-only peer history session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerHistoryMeetingMeta {
    pub id: String,
    pub title: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub status: String,
    pub segment_count: usize,
}

/// Read-only source of local dictations and meeting metadata backing a peer history session.
pub trait PeerHistorySource: Send + Sync {
    /// Returns up to `limit` latest local dictations (most recent first).
    fn latest_dictations(&self, limit: usize) -> Vec<PeerHistoryDictation>;

    /// Returns bounded metadata for local meetings (most recent first).
    fn meeting_metadata(&self, limit: usize) -> Vec<PeerHistoryMeetingMeta>;
}

/// In-memory [`PeerHistorySource`] for tests and standalone usage.
#[derive(Debug, Default)]
pub struct InMemoryHistorySource {
    dictations: Mutex<Vec<PeerHistoryDictation>>,
    meetings: Mutex<Vec<PeerHistoryMeetingMeta>>,
}

impl InMemoryHistorySource {
    #[must_use]
    pub fn new(
        dictations: Vec<PeerHistoryDictation>,
        meetings: Vec<PeerHistoryMeetingMeta>,
    ) -> Self {
        Self {
            dictations: Mutex::new(dictations),
            meetings: Mutex::new(meetings),
        }
    }

    /// Replace the previous grant's snapshot with the current newest-first records.
    pub fn replace_dictations(&self, mut items: Vec<PeerHistoryDictation>) {
        items.truncate(PEER_HISTORY_MAX_DICTATIONS);
        *self
            .dictations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = items;
    }

    pub fn push_dictation(&self, item: PeerHistoryDictation) {
        self.dictations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(0, item);
    }

    pub fn push_meeting(&self, item: PeerHistoryMeetingMeta) {
        self.meetings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(0, item);
    }
}

impl PeerHistorySource for InMemoryHistorySource {
    fn latest_dictations(&self, limit: usize) -> Vec<PeerHistoryDictation> {
        self.dictations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .take(limit)
            .cloned()
            .collect()
    }

    fn meeting_metadata(&self, limit: usize) -> Vec<PeerHistoryMeetingMeta> {
        self.meetings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Snapshot of an active time-limited peer history session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerHistorySessionInfo {
    pub device_id: String,
    pub device_name: String,
    pub connection_id: Option<String>,
    pub remaining: Duration,
}

struct ActiveHistorySession {
    device_id: String,
    device_name: String,
    connection_id: Option<String>,
    expires_at: Instant,
}

/// Enforces `a17-direct-history` & `a20-peer-history-session`:
/// - Explicitly opened for one named peer for at most 15 minutes (`PEER_HISTORY_TTL`).
/// - Strictly read-only, capped to the latest 20 local dictations + meeting metadata.
/// - Disconnecting or closing the session immediately revokes the grant.
pub struct PeerHistorySessionStore {
    source: Arc<dyn PeerHistorySource>,
    clock: Arc<dyn MonotonicClock>,
    ttl: Duration,
    session: Mutex<Option<ActiveHistorySession>>,
}

impl PeerHistorySessionStore {
    /// Creates a store with the standard 15-minute TTL and system monotonic clock.
    #[must_use]
    pub fn new(source: Arc<dyn PeerHistorySource>) -> Self {
        Self::with_clock(source, Arc::new(SystemMonotonicClock), PEER_HISTORY_TTL)
    }

    /// Creates a store with an injected clock and TTL (for deterministic expiry tests).
    #[must_use]
    pub fn with_clock(
        source: Arc<dyn PeerHistorySource>,
        clock: Arc<dyn MonotonicClock>,
        ttl: Duration,
    ) -> Self {
        Self {
            source,
            clock,
            ttl,
            session: Mutex::new(None),
        }
    }

    /// Opens an explicit 15-minute read-only history session for `device_id` (`device_name`).
    pub fn open_session(
        &self,
        device_id: impl Into<String>,
        device_name: impl Into<String>,
        connection_id: Option<String>,
    ) -> PeerHistorySessionInfo {
        let now = self.clock.now();
        let active = ActiveHistorySession {
            device_id: device_id.into(),
            device_name: device_name.into(),
            connection_id,
            expires_at: now + self.ttl,
        };
        let info = PeerHistorySessionInfo {
            device_id: active.device_id.clone(),
            device_name: active.device_name.clone(),
            connection_id: active.connection_id.clone(),
            remaining: self.ttl,
        };
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(active);
        info
    }

    /// Binds a live connection ID to an open session for `device_id`.
    pub fn attach_connection(&self, device_id: &str, connection_id: &str) -> bool {
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = self.clock.now();
        if let Some(active) = guard.as_mut() {
            if now >= active.expires_at {
                *guard = None;
                return false;
            }
            if active.device_id == device_id {
                active.connection_id = Some(connection_id.to_owned());
                return true;
            }
        }
        false
    }

    /// Explicitly closes and revokes any active session.
    pub fn close_session(&self) {
        *self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Revokes the active session when its bound connection disconnects.
    pub fn disconnect(&self, connection_id: &str) {
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().and_then(|s| s.connection_id.as_deref()) == Some(connection_id) {
            *guard = None;
        }
    }

    /// Returns the currently active session if open and unexpired.
    #[must_use]
    pub fn active_session(&self) -> Option<PeerHistorySessionInfo> {
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = self.clock.now();
        let active = guard.as_ref()?;
        if now >= active.expires_at {
            *guard = None;
            return None;
        }
        Some(PeerHistorySessionInfo {
            device_id: active.device_id.clone(),
            device_name: active.device_name.clone(),
            connection_id: active.connection_id.clone(),
            remaining: active.expires_at - now,
        })
    }

    /// Handles a read-only history query from `device_id` (`"transcriptions"`, `"transcription"`,
    /// `"meetings"`).
    ///
    /// Enforces:
    /// - Session must be open for `device_id` and not expired (else `"sharing_disabled"`).
    /// - Dictation list is strictly capped to the latest [`PEER_HISTORY_MAX_DICTATIONS`] (20).
    /// - Single-dictation lookup only exposes items within the latest 20 dictations.
    /// - Meetings return metadata only.
    /// - Any unknown or mutating operation is rejected with `"invalid_request"`.
    pub fn query(&self, device_id: &str, operation: &str, params: &Value) -> Result<Value, String> {
        {
            let mut guard = self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = self.clock.now();
            match guard.as_ref() {
                Some(active) if now >= active.expires_at => {
                    *guard = None;
                    return Err("sharing_disabled".to_owned());
                }
                Some(active) if active.device_id == device_id => {}
                _ => return Err("sharing_disabled".to_owned()),
            }
        }

        match operation {
            "transcriptions" => {
                let raw_limit = params.get("limit");
                let limit = match raw_limit {
                    None => PEER_HISTORY_MAX_DICTATIONS,
                    Some(v) => {
                        let Some(n) = v.as_i64() else {
                            return Err("invalid_request".to_owned());
                        };
                        if n <= 0 {
                            return Err("invalid_request".to_owned());
                        }
                        (n as usize).min(PEER_HISTORY_MAX_DICTATIONS)
                    }
                };
                let query = params
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let mut rows = self.source.latest_dictations(PEER_HISTORY_MAX_DICTATIONS);
                if !query.is_empty() {
                    rows.retain(|d| {
                        d.text.to_ascii_lowercase().contains(&query)
                            || d.title
                                .as_deref()
                                .is_some_and(|t| t.to_ascii_lowercase().contains(&query))
                    });
                }
                rows.truncate(limit);
                Ok(json!({"items": rows, "count": rows.len()}))
            }
            "transcription" => {
                let Some(record_id) = params
                    .get("record_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    return Err("invalid_request".to_owned());
                };
                let exposed = self.source.latest_dictations(PEER_HISTORY_MAX_DICTATIONS);
                let found = exposed.into_iter().find(|d| d.id == record_id);
                match found {
                    Some(item) => Ok(json!({"item": item})),
                    None => Err("not_found".to_owned()),
                }
            }
            "meetings" => {
                let limit = params
                    .get("limit")
                    .and_then(Value::as_i64)
                    .map_or(PEER_HISTORY_MAX_DICTATIONS, |n| {
                        n.clamp(1, PEER_HISTORY_MAX_DICTATIONS as i64) as usize
                    });
                let meetings = self.source.meeting_metadata(limit);
                Ok(json!({"meetings": meetings, "count": meetings.len()}))
            }
            _ => Err("invalid_request".to_owned()),
        }
    }
}

// ---------------------------------------------------------------------------
// Direct History Broker (`purpose == "history"` WebSocket Channel)
// ---------------------------------------------------------------------------

/// Status of a paired client's direct-history channel on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHistoryStatus {
    pub device_id: String,
    pub name: String,
    /// `"online"`, `"sharing_disabled"`, or `"unavailable"`.
    pub status: String,
}

/// Outbound command pushed onto a connected direct-history WebSocket task.
#[derive(Debug)]
pub enum HistoryPeerOutbound {
    SendText(String),
    Close { code: u16, reason: String },
}

struct BrokerPeer {
    conn_id: String,
    token: String,
    enabled: bool,
    outbound: mpsc::UnboundedSender<HistoryPeerOutbound>,
    pending: HashMap<String, oneshot::Sender<Result<Value, String>>>,
}

struct BrokerInner {
    accepting: bool,
    peers: HashMap<String, BrokerPeer>,
}

/// Host-side broker coordinating paired `purpose == "history"` WebSocket channels.
pub struct HistoryBroker {
    registry: Arc<DeviceRegistry>,
    timeout: Duration,
    inner: Mutex<BrokerInner>,
}

impl HistoryBroker {
    #[must_use]
    pub fn new(registry: Arc<DeviceRegistry>, timeout: Duration) -> Self {
        Self {
            registry,
            timeout,
            inner: Mutex::new(BrokerInner {
                accepting: true,
                peers: HashMap::new(),
            }),
        }
    }

    pub fn start(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .accepting = true;
    }

    /// Registers an authenticated history peer connection, replacing any prior connection for the
    /// same device (closing the old one with `1001 "history connection replaced"`).
    pub fn register_peer(
        &self,
        device_id: String,
        conn_id: String,
        token: String,
        enabled: bool,
        outbound: mpsc::UnboundedSender<HistoryPeerOutbound>,
    ) -> Result<(), (u16, &'static str)> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.accepting {
            return Err((1001, "host stopped sharing"));
        }
        let previous = guard.peers.insert(
            device_id,
            BrokerPeer {
                conn_id,
                token,
                enabled,
                outbound,
                pending: HashMap::new(),
            },
        );
        drop(guard);

        if let Some(mut old) = previous {
            for (_, tx) in old.pending.drain() {
                let _ = tx.send(Err("unavailable".to_owned()));
            }
            let _ = old.outbound.send(HistoryPeerOutbound::Close {
                code: 1001,
                reason: "history connection replaced".to_owned(),
            });
        }
        Ok(())
    }

    /// Processes an incoming `history_result` text frame from a connected history peer.
    /// Returns `false` if the frame is invalid or the device token was revoked (caller should
    /// close the connection).
    pub fn on_result_text(&self, device_id: &str, conn_id: &str, text: &str) -> bool {
        let Ok(reply) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        if reply.get("type").and_then(Value::as_str) != Some("history_result") {
            return false;
        }
        let Some(query_id) = reply.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return false;
        };

        let token = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(peer) = guard.peers.get(device_id) else {
                return false;
            };
            if peer.conn_id != conn_id {
                return false;
            }
            peer.token.clone()
        };

        if self.registry.authenticate(&token).is_none() {
            return false;
        }

        let waiter = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .peers
                .get_mut(device_id)
                .filter(|p| p.conn_id == conn_id)
                .and_then(|p| p.pending.remove(&query_id))
        };

        if let Some(tx) = waiter {
            if let Some(err) = reply.get("error").and_then(Value::as_str) {
                let _ = tx.send(Err(err.to_owned()));
            } else if let Some(result) = reply.get("result") {
                let _ = tx.send(Ok(result.clone()));
            } else {
                let _ = tx.send(Err("unavailable".to_owned()));
            }
        }
        true
    }

    /// Cleans up a closed history peer connection and wakes all pending queries.
    pub fn on_close(&self, device_id: &str, conn_id: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let should_remove = guard
            .peers
            .get(device_id)
            .is_some_and(|p| p.conn_id == conn_id);
        if should_remove && let Some(mut peer) = guard.peers.remove(device_id) {
            for (_, tx) in peer.pending.drain() {
                let _ = tx.send(Err("unavailable".to_owned()));
            }
        }
    }

    /// Removes a specific device (or all devices when `device_id` is `None`, also stopping
    /// acceptance of new connections).
    pub fn remove(&self, device_id: Option<&str>) {
        let removed: Vec<BrokerPeer> = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if device_id.is_none() {
                guard.accepting = false;
            }
            if let Some(id) = device_id {
                guard.peers.remove(id).into_iter().collect()
            } else {
                guard.peers.drain().map(|(_, v)| v).collect()
            }
        };
        for mut peer in removed {
            for (_, tx) in peer.pending.drain() {
                let _ = tx.send(Err("unavailable".to_owned()));
            }
            let _ = peer.outbound.send(HistoryPeerOutbound::Close {
                code: 1001,
                reason: "history connection closed".to_owned(),
            });
        }
    }

    /// Lists connection statuses for all registered paired devices.
    #[must_use]
    pub fn clients(&self) -> Vec<ClientHistoryStatus> {
        let devices = self.registry.list();
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        devices
            .into_iter()
            .map(|dev| {
                let status = match guard.peers.get(&dev.id) {
                    None => "unavailable",
                    Some(p) if p.enabled => "online",
                    Some(_) => "sharing_disabled",
                }
                .to_owned();
                ClientHistoryStatus {
                    device_id: dev.id,
                    name: dev.name,
                    status,
                }
            })
            .collect()
    }

    /// Sends a `history_query` to a connected paired client and awaits its `history_result`.
    pub async fn query(
        &self,
        device_id: &str,
        operation: &str,
        params: Value,
    ) -> Result<Value, RemoteError> {
        if self.registry.get(device_id).is_none() {
            return Err(RemoteError::HistoryUnavailable("unavailable".to_owned()));
        }
        let query_id = Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        let frame_text = crate::wire::dumps_default(&json!({
            "type": "history_query",
            "id": query_id,
            "operation": operation,
            "params": params,
        }))?;

        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(peer) = guard.peers.get_mut(device_id) else {
                return Err(RemoteError::HistoryUnavailable("unavailable".to_owned()));
            };
            if !peer.enabled {
                return Err(RemoteError::HistoryUnavailable(
                    "sharing_disabled".to_owned(),
                ));
            }
            if peer.pending.len() >= MAX_PENDING_HISTORY_QUERIES {
                return Err(RemoteError::HistoryUnavailable("unavailable".to_owned()));
            }
            if peer
                .outbound
                .send(HistoryPeerOutbound::SendText(frame_text))
                .is_err()
            {
                return Err(RemoteError::HistoryUnavailable("unavailable".to_owned()));
            }
            peer.pending.insert(query_id.clone(), tx);
        }

        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(code))) => Err(RemoteError::HistoryUnavailable(code)),
            Ok(Err(_)) | Err(_) => {
                let mut guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(peer) = guard.peers.get_mut(device_id) {
                    peer.pending.remove(&query_id);
                }
                Err(RemoteError::HistoryUnavailable("unavailable".to_owned()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_history_session_caps_at_20_read_only_and_expires_after_15_minutes() {
        let dictations: Vec<PeerHistoryDictation> = (0..30)
            .map(|i| PeerHistoryDictation {
                id: format!("d{i}"),
                text: format!("Dictation {i}"),
                timestamp: format!("2026-12-14T10:{i:02}:00+00:00"),
                model: "parakeet-v3".into(),
                title: None,
            })
            .collect();
        let meetings = vec![PeerHistoryMeetingMeta {
            id: "m1".into(),
            title: "Standup".into(),
            started_at: "2026-12-14T09:00:00+00:00".into(),
            ended_at: Some("2026-12-14T09:15:00+00:00".into()),
            status: "ended".into(),
            segment_count: 14,
        }];
        let source = Arc::new(InMemoryHistorySource::new(dictations, meetings));
        let clock = Arc::new(FakeMonotonicClock::new());
        let store = PeerHistorySessionStore::with_clock(source, clock.clone(), PEER_HISTORY_TTL);

        // Closed by default.
        assert_eq!(
            store.query("dev1", "transcriptions", &json!({})),
            Err("sharing_disabled".to_owned())
        );

        // Open 15-minute session for dev1.
        let info = store.open_session("dev1", "Laptop", Some("conn-1".into()));
        assert_eq!(info.remaining, PEER_HISTORY_TTL);

        // Another peer is denied.
        assert_eq!(
            store.query("dev2", "transcriptions", &json!({})),
            Err("sharing_disabled".to_owned())
        );

        // Requesting 50 dictations is capped to 20.
        let res = store
            .query("dev1", "transcriptions", &json!({"limit": 50}))
            .expect("query dictations");
        assert_eq!(res["items"].as_array().unwrap().len(), 20);

        // Dictation #25 is outside the latest 20 window and not exposed.
        assert_eq!(
            store.query("dev1", "transcription", &json!({"record_id": "d25"})),
            Err("not_found".to_owned())
        );
        // Dictation #3 is inside the window.
        assert!(
            store
                .query("dev1", "transcription", &json!({"record_id": "d3"}))
                .is_ok()
        );

        // Meeting metadata is exposed.
        let m = store
            .query("dev1", "meetings", &json!({}))
            .expect("meetings");
        assert_eq!(m["meetings"][0]["title"], "Standup");

        // Mutating/unknown operations are rejected.
        assert_eq!(
            store.query("dev1", "delete_transcription", &json!({"record_id": "d0"})),
            Err("invalid_request".to_owned())
        );

        // Advance clock by 14m59s -> still active.
        clock.advance(Duration::from_secs(14 * 60 + 59));
        assert!(store.active_session().is_some());

        // Advance 2 more seconds (past 15m) -> expired and revoked!
        clock.advance(Duration::from_secs(2));
        assert!(store.active_session().is_none());
        assert_eq!(
            store.query("dev1", "transcriptions", &json!({})),
            Err("sharing_disabled".to_owned())
        );

        // Re-open and disconnect revokes immediately.
        store.open_session("dev1", "Laptop", Some("conn-2".into()));
        assert!(store.active_session().is_some());
        store.disconnect("conn-2");
        assert!(store.active_session().is_none());
    }
}
