//! Remote Engine TLS WebSocket client (`RemoteClient`, `RemoteConnection`, and
//! `HistoryChannelClient`).
//!
//! Uses SHA-256 certificate pinning (`PinnedCertVerifier`) on all paired connections, verifies
//! commit-reveal SAS codes and returned fingerprints on pairing to stop MITM attacks, and runs
//! 20-second keepalive pings with steady-clock latency tracking.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::RemoteError;
use crate::history::PeerHistorySessionStore;
use crate::invite::InviteLink;
use crate::pairing::{ClientPairing, clean_pairing_code};
use crate::reachability::is_tailscale_ip;
use crate::tls::{CertPinMode, connect_tls_ws, connect_tls_ws_with_timeouts};
use crate::wire::{
    CLOSE_ENGINE_CHANGED, CLOSE_NORMAL, DEFAULT_REQUEST_TIMEOUT_S, ENGINE_PATH,
    HANDSHAKE_TIMEOUT_S, KEEPALIVE_INTERVAL_S, MAX_MESSAGE_BYTES, PAIRING_NONCE_BYTES,
    PROTOCOL_VERSION, constant_time_eq, dumps_default, encode_audio, format_address, format_sas,
    hex_decode, hex_encode_lower, pack_payload_request, pairing_commitment, pairing_sas,
};

/// Result of probing a remote host (`probe_host`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub protocol: u32,
    pub host_name: String,
    pub engine: Value,
    pub tailscale_pairing: bool,
    pub approval: bool,
    pub fingerprint: String,
}

/// Result of pairing with a remote host (`pair_with_code`, `pair_with_tailscale`,
/// `request_pairing`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResult {
    pub token: String,
    pub device_id: String,
    pub host_name: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub alternates: Vec<String>,
    pub via: String,
}

impl PairResult {
    /// Converts this pairing result into a persistable [`ClientPairing`] for `host:port`.
    #[must_use]
    pub fn into_client_pairing(self, host: impl Into<String>, port: u16) -> ClientPairing {
        ClientPairing {
            host: host.into(),
            port,
            fingerprint: self.fingerprint,
            host_name: self.host_name,
            device_id: self.device_id,
            paired_at: chrono::Utc::now()
                .format("%Y-%m-%dT%H:%M:%S+00:00")
                .to_string(),
            alternates: self.alternates,
            via: self.via,
            paired_name: None,
        }
    }
}

/// Options for opening an authenticated [`RemoteConnection`].
#[derive(Debug, Clone)]
pub struct RemoteConnectOptions {
    pub product_name: String,
    pub connect_timeout: Duration,
    pub keepalive_interval: Duration,
    pub reports_recording: bool,
    pub routes: Option<Arc<crate::HostRoutes>>,
}

impl Default for RemoteConnectOptions {
    fn default() -> Self {
        Self {
            product_name: "OpenWhisper".to_owned(),
            connect_timeout: Duration::from_secs(6),
            keepalive_interval: Duration::from_secs(KEEPALIVE_INTERVAL_S),
            reports_recording: false,
            routes: None,
        }
    }
}

/// Stateless client entrypoints for probing and pairing with a remote OpenWhisper host.
pub struct RemoteClient {
    product_name: String,
    connect_timeout: Duration,
}

impl Default for RemoteClient {
    fn default() -> Self {
        Self::new("OpenWhisper")
    }
}

impl RemoteClient {
    #[must_use]
    pub fn new(product_name: impl Into<String>) -> Self {
        Self {
            product_name: product_name.into(),
            connect_timeout: Duration::from_secs(6),
        }
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Probes `host:port` at `/openwhisper/v1/engine` (or custom `path` via `probe_path`).
    pub async fn probe_host(&self, host: &str, port: u16) -> Result<ProbeResult, RemoteError> {
        self.probe_path(host, port, ENGINE_PATH).await
    }

    /// Probes a specific WebSocket path (useful for verifying wrong-path HTTP 404 handling).
    pub async fn probe_path(
        &self,
        host: &str,
        port: u16,
        path: &str,
    ) -> Result<ProbeResult, RemoteError> {
        self.probe_path_with_tcp_timeout(host, port, path, self.connect_timeout)
            .await
    }

    pub(crate) async fn probe_path_with_tcp_timeout(
        &self,
        host: &str,
        port: u16,
        path: &str,
        tcp_timeout: Duration,
    ) -> Result<ProbeResult, RemoteError> {
        let mut conn = connect_tls_ws_with_timeouts(
            host,
            port,
            path,
            CertPinMode::CaptureOnly,
            tcp_timeout,
            self.connect_timeout,
            &self.product_name,
        )
        .await?;

        let req = dumps_default(&json!({"type": "probe", "protocol": PROTOCOL_VERSION}))?;
        conn.stream
            .send(Message::Text(req.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let reply =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        let _ = conn.stream.close(None).await;

        if reply.get("type").and_then(Value::as_str) != Some("probe") {
            return Err(RemoteError::Protocol(
                "The host sent a reply this version can't read.".to_owned(),
            ));
        }

        let host_name = reply
            .get("host")
            .and_then(|h| h.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(host)
            .to_owned();

        Ok(ProbeResult {
            protocol: reply.get("protocol").and_then(Value::as_u64).unwrap_or(0) as u32,
            host_name,
            engine: reply.get("engine").cloned().unwrap_or_else(|| json!({})),
            tailscale_pairing: reply
                .get("tailscale_pairing")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            approval: reply
                .get("approval")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            fingerprint: conn.peer_fingerprint,
        })
    }

    /// Pairs with `host:port` using a 6-digit pairing code shown on the host.
    pub async fn pair_with_code(
        &self,
        host: &str,
        port: u16,
        raw_code: &str,
        device_name: &str,
    ) -> Result<PairResult, RemoteError> {
        self.send_code(host, port, raw_code, device_name, CertPinMode::CaptureOnly)
            .await
    }

    /// Pairs with the host an invite names. The code goes only to a computer that shows the
    /// certificate in the invite; one with another certificate stops the pairing.
    pub async fn pair_with_invite(
        &self,
        invite: &InviteLink,
        device_name: &str,
    ) -> Result<(String, PairResult), RemoteError> {
        let mut first_problem = None;
        for host in std::iter::once(&invite.host).chain(&invite.alternates) {
            let pin = CertPinMode::Pinned(invite.fingerprint.clone());
            match self
                .send_code(host, invite.port, &invite.code, device_name, pin)
                .await
            {
                Ok(result) => return Ok((host.clone(), result)),
                Err(err @ (RemoteError::Unreachable { .. } | RemoteError::Timeout(_))) => {
                    first_problem.get_or_insert(err);
                }
                Err(err) => return Err(err),
            }
        }
        Err(first_problem.unwrap_or_else(|| {
            RemoteError::InvalidInput("The invite has no address to try.".to_owned())
        }))
    }

    async fn send_code(
        &self,
        host: &str,
        port: u16,
        raw_code: &str,
        device_name: &str,
        pin: CertPinMode,
    ) -> Result<PairResult, RemoteError> {
        let digits = clean_pairing_code(raw_code)?;
        let mut conn = connect_tls_ws(
            host,
            port,
            ENGINE_PATH,
            pin,
            self.connect_timeout,
            &self.product_name,
        )
        .await?;

        let msg = dumps_default(&json!({
            "type": "pair",
            "protocol": PROTOCOL_VERSION,
            "device_name": device_name,
            "code": digits,
        }))?;
        conn.stream
            .send(Message::Text(msg.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let reply =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        let _ = conn.stream.close(None).await;

        parse_pair_reply(&reply, &conn.peer_fingerprint, host, "code")
    }

    /// Pairs with `host:port` over Tailscale without a code.
    pub async fn pair_with_tailscale(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
    ) -> Result<PairResult, RemoteError> {
        self.pair_tailscale(host, port, device_name, CertPinMode::CaptureOnly)
            .await
    }

    /// Keep the certificate seen in the ownership-checked Tailscale probe.
    pub async fn pair_with_discovered_peer(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
        fingerprint: String,
    ) -> Result<PairResult, RemoteError> {
        self.pair_tailscale(host, port, device_name, CertPinMode::Pinned(fingerprint))
            .await
    }

    async fn pair_tailscale(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
        pin: CertPinMode,
    ) -> Result<PairResult, RemoteError> {
        let mut conn = connect_tls_ws(
            host,
            port,
            ENGINE_PATH,
            pin,
            self.connect_timeout,
            &self.product_name,
        )
        .await?;

        let msg = dumps_default(&json!({
            "type": "pair",
            "protocol": PROTOCOL_VERSION,
            "device_name": device_name,
            "tailscale": true,
        }))?;
        conn.stream
            .send(Message::Text(msg.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let reply =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        let _ = conn.stream.close(None).await;

        parse_pair_reply(&reply, &conn.peer_fingerprint, host, "tailscale")
    }

    /// Runs the commit-reveal SAS approval pairing flow with `host:port`.
    ///
    /// - Calls `on_sas(raw_6_digits, formatted_3_3)` once the host's commitment is verified.
    /// - Cancels cleanly (sending `{"type": "pair_cancel"}`) if `cancel_rx` resolves.
    /// - Verifies that the host's revealed nonce matches `pair_commit` and that the paired reply's
    ///   fingerprint matches the TLS socket's observed certificate.
    pub async fn request_pairing<F>(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
        mut on_sas: F,
        cancel_rx: Option<oneshot::Receiver<()>>,
    ) -> Result<PairResult, RemoteError>
    where
        F: FnMut(&str, &str),
    {
        self.request_pairing_with_identity(
            host,
            port,
            device_name,
            |sas, _| on_sas(sas, &format_sas(sas)),
            cancel_rx,
        )
        .await
    }

    /// Report the comparison digits and the actual certificate fingerprint
    /// from this same TLS connection to clients that display both.
    pub async fn request_pairing_with_identity<F>(
        &self,
        host: &str,
        port: u16,
        device_name: &str,
        mut on_identity: F,
        mut cancel_rx: Option<oneshot::Receiver<()>>,
    ) -> Result<PairResult, RemoteError>
    where
        F: FnMut(&str, &str),
    {
        let mut conn = connect_tls_ws(
            host,
            port,
            ENGINE_PATH,
            CertPinMode::CaptureOnly,
            self.connect_timeout,
            &self.product_name,
        )
        .await?;

        let req = dumps_default(&json!({
            "type": "pair_request",
            "protocol": PROTOCOL_VERSION,
            "device_name": device_name,
        }))?;
        conn.stream
            .send(Message::Text(req.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let commit_reply =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        if commit_reply.get("type").and_then(Value::as_str) == Some("error") {
            return Err(pair_error_from_json(&commit_reply));
        }
        if commit_reply.get("type").and_then(Value::as_str) != Some("pair_commit") {
            return Err(RemoteError::Protocol(
                "The host sent a pairing reply this version can't read.".to_owned(),
            ));
        }
        let commit_hex = commit_reply
            .get("commit")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RemoteError::Protocol(
                    "The host sent a pairing reply this version can't read.".to_owned(),
                )
            })?
            .to_ascii_lowercase();

        let mut client_nonce = [0u8; PAIRING_NONCE_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut client_nonce);
        let nonce_msg = dumps_default(&json!({
            "type": "pair_nonce",
            "nonce": hex_encode_lower(&client_nonce),
        }))?;
        conn.stream
            .send(Message::Text(nonce_msg.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let reveal_reply =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        if reveal_reply.get("type").and_then(Value::as_str) == Some("error") {
            return Err(pair_error_from_json(&reveal_reply));
        }
        if reveal_reply.get("type").and_then(Value::as_str) != Some("pair_reveal") {
            return Err(RemoteError::Protocol(
                "The host sent a pairing reply this version can't read.".to_owned(),
            ));
        }

        let host_nonce = reveal_reply
            .get("nonce")
            .and_then(Value::as_str)
            .and_then(hex_decode)
            .filter(|b| b.len() == PAIRING_NONCE_BYTES)
            .ok_or_else(|| {
                RemoteError::Protocol(
                    "The host's pairing answer didn't check out. Pairing was stopped; try again on a network you trust.".to_owned(),
                )
            })?;

        let expected_commit = pairing_commitment(&host_nonce);
        if !constant_time_eq(expected_commit.as_bytes(), commit_hex.as_bytes()) {
            let _ = conn.stream.close(None).await;
            return Err(RemoteError::CertificateMismatch(
                "The host's pairing answer didn't check out. Pairing was stopped; try again on a network you trust.".to_owned(),
            ));
        }

        let sas = pairing_sas(&host_nonce, &client_nonce, &conn.peer_fingerprint);
        on_identity(&sas, &conn.peer_fingerprint);

        // Wait up to 150 s for host approval, cancel, or close.
        let answer_timeout = Duration::from_secs(150);
        let final_reply = match &mut cancel_rx {
            Some(rx) => {
                tokio::select! {
                    _ = rx => {
                        let cancel_msg = dumps_default(&json!({"type": "pair_cancel"}))?;
                        let _ = conn.stream.send(Message::Text(cancel_msg.into())).await;
                        let _ = conn.stream.close(None).await;
                        return Err(RemoteError::PairingCanceled("Pairing canceled.".to_owned()));
                    }
                    res = read_json_text(&mut conn.stream, answer_timeout) => res,
                }
            }
            None => read_json_text(&mut conn.stream, answer_timeout).await,
        };

        let reply = match final_reply {
            Ok(v) => v,
            Err(RemoteError::Timeout(_)) => {
                return Err(RemoteError::Timeout(
                    "The host didn't answer in time. Try again.".to_owned(),
                ));
            }
            Err(RemoteError::ConnectionLost { .. }) => {
                return Err(RemoteError::ConnectionLost {
                    sent: true,
                    message: "The host closed the connection before answering.".to_owned(),
                });
            }
            Err(err) => return Err(err),
        };
        let _ = conn.stream.close(None).await;

        parse_pair_reply(&reply, &conn.peer_fingerprint, host, "approval")
    }
}

fn pair_error_from_json(reply: &Value) -> RemoteError {
    let code = reply.get("code").and_then(Value::as_str).map(str::to_owned);
    let message = reply
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("The host refused to pair.")
        .to_owned();
    RemoteError::PairingFailed { code, message }
}

fn parse_pair_reply(
    reply: &Value,
    socket_fingerprint: &str,
    dialed_host: &str,
    via: &str,
) -> Result<PairResult, RemoteError> {
    if reply.get("type").and_then(Value::as_str) == Some("error") {
        return Err(pair_error_from_json(reply));
    }
    let token = reply
        .get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty());
    if reply.get("type").and_then(Value::as_str) != Some("paired") || token.is_none() {
        return Err(RemoteError::Protocol(
            "The host sent a pairing reply this version can't read.".to_owned(),
        ));
    }
    let token = token.unwrap().to_owned();
    let device_id = reply
        .get("device_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let host_obj = reply.get("host").and_then(Value::as_object);
    let reported_fp = host_obj
        .and_then(|h| h.get("fingerprint"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !reported_fp.is_empty()
        && !constant_time_eq(
            reported_fp.to_ascii_uppercase().as_bytes(),
            socket_fingerprint.to_ascii_uppercase().as_bytes(),
        )
    {
        return Err(RemoteError::CertificateMismatch(
            "The host's certificate didn't match what it reported. Pairing was stopped; try again on a network you trust.".to_owned(),
        ));
    }

    let host_name = host_obj
        .and_then(|h| h.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(dialed_host)
        .to_owned();

    let mut addresses = Vec::new();
    let mut alternates = Vec::new();
    if let Some(arr) = host_obj
        .and_then(|h| h.get("addresses"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(addr) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let s = addr.to_owned();
                if !addresses.contains(&s) {
                    addresses.push(s.clone());
                }
                if s != dialed_host && !alternates.contains(&s) {
                    alternates.push(s);
                }
            }
        }
    }

    Ok(PairResult {
        token,
        device_id,
        host_name,
        fingerprint: socket_fingerprint.to_ascii_uppercase(),
        addresses,
        alternates,
        via: via.to_owned(),
    })
}

async fn read_json_text(
    ws: &mut crate::tls::ClientWsStream,
    timeout: Duration,
) -> Result<Value, RemoteError> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(RemoteError::Timeout(
                "The host didn't answer in time.".to_owned(),
            ));
        }
        match tokio::time::timeout(deadline - now, ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                let parsed: Value = serde_json::from_str(txt.as_str()).map_err(|_| {
                    RemoteError::Protocol(
                        "The host sent a reply this version can't read.".to_owned(),
                    )
                })?;
                if !parsed.is_object() {
                    return Err(RemoteError::Protocol(
                        "The host sent a reply this version can't read.".to_owned(),
                    ));
                }
                return Ok(parsed);
            }
            Ok(Some(Ok(Message::Ping(p)))) => {
                let _ = ws.send(Message::Pong(p)).await;
            }
            Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                return Err(RemoteError::ConnectionLost {
                    sent: true,
                    message: "The host closed the connection.".to_owned(),
                });
            }
            Ok(Some(Ok(Message::Binary(_)))) => {
                return Err(RemoteError::Protocol(
                    "The host sent a reply this version can't read.".to_owned(),
                ));
            }
            Ok(Some(Ok(Message::Frame(_)))) => {}
            Err(_) => {
                return Err(RemoteError::Timeout(
                    "The host didn't answer in time.".to_owned(),
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Authenticated Persistent RemoteConnection
// ---------------------------------------------------------------------------

enum OutboundCmd {
    SendBinary(Vec<u8>),
    Close,
}

type PendingReplyMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RemoteError>>>>>;

// Dropping a request (including on Cancel) abandons only that serial.
// The reader ignores late replies and keeps routing subsequent requests.
struct PendingReply {
    pending: PendingReplyMap,
    id: u64,
}

impl Drop for PendingReply {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Persistent authenticated TLS WebSocket connection to a paired remote engine host.
pub struct RemoteConnection {
    pub(crate) host_name: String,
    where_str: String,
    via_tailscale: bool,
    ready: Value,
    pub(crate) tracks_recording: bool,
    outbound: mpsc::UnboundedSender<OutboundCmd>,
    pending: PendingReplyMap,
    next_id: AtomicU64,
    alive: Arc<AtomicBool>,
    close_code: Arc<AtomicU16>,
    beats: Arc<AtomicU64>,
    link_changed: Arc<tokio::sync::Notify>,
    latency_ms: Arc<Mutex<Option<f64>>>,
    io_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RemoteConnection {
    /// Connects to a paired host with SHA-256 certificate pinning, sends `hello`, awaits `ready`,
    /// and starts the keepalive ping/pong and response reader task.
    pub async fn connect(
        pairing: &ClientPairing,
        token: &str,
        options: RemoteConnectOptions,
    ) -> Result<Self, RemoteError> {
        let (mut connected, route) = options.open_paired(pairing).await?;
        let where_str = format_address(&route.host, route.port);
        let mut hello = Map::new();
        hello.insert("type".to_owned(), Value::String("hello".to_owned()));
        hello.insert("protocol".to_owned(), json!(PROTOCOL_VERSION));
        hello.insert("token".to_owned(), Value::String(token.to_owned()));
        if options.reports_recording {
            hello.insert(
                "capabilities".to_owned(),
                json!({"recording_activity": true}),
            );
        }
        let hello_text = dumps_default(&Value::Object(hello))?;
        let send_res = connected
            .stream
            .send(Message::Text(hello_text.into()))
            .await;

        // Even if sending `hello` raced with a host busy reply + close 4429, read the queued reply!
        let reply = match read_json_text(
            &mut connected.stream,
            Duration::from_secs(HANDSHAKE_TIMEOUT_S),
        )
        .await
        {
            Ok(v) => v,
            Err(err) => {
                if send_res.is_err() {
                    return Err(RemoteError::ConnectionLost {
                        sent: false,
                        message: format!("Lost the connection to {where_str}."),
                    });
                }
                return Err(err);
            }
        };

        if reply.get("type").and_then(Value::as_str) == Some("error") {
            let code = reply.get("code").and_then(Value::as_str).unwrap_or("");
            let message = reply
                .get("message")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("The host refused the connection.")
                .to_owned();
            if code == "busy" {
                let retry_after_ms = reply
                    .get("retry_after_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000);
                return Err(RemoteError::Busy {
                    message,
                    retry_after_ms,
                });
            }
            if code == "unauthorized" {
                return Err(RemoteError::Unauthorized(message));
            }
            return Err(RemoteError::Request {
                code: (!code.is_empty()).then(|| code.to_owned()),
                message,
                retry_after_ms: None,
            });
        }

        if reply.get("type").and_then(Value::as_str) != Some("ready") {
            return Err(RemoteError::Protocol(
                "The host sent a reply this version can't read.".to_owned(),
            ));
        }

        let via_tailscale = connected.peer_addr.is_some_and(|a| is_tailscale_ip(a.ip()));
        let host_name = route
            .before
            .name_for(reply["host"]["name"].as_str().unwrap_or_default());
        route.arrived(&options, &reply).await;

        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<OutboundCmd>();
        let pending: PendingReplyMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let close_code = Arc::new(AtomicU16::new(0));
        let beats = Arc::new(AtomicU64::new(0));
        let latency_ms = Arc::new(Mutex::new(None));

        let link_changed = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&link_changed);
        let task_pending = Arc::clone(&pending);
        let task_alive = Arc::clone(&alive);
        let task_close_code = Arc::clone(&close_code);
        let task_beats = Arc::clone(&beats);
        let task_latency = Arc::clone(&latency_ms);
        let task_where = where_str.clone();
        let keepalive = options.keepalive_interval;

        let io_task = tokio::spawn(async move {
            let mut ws = connected.stream;
            // Send an initial ping right after `ready` to measure latency immediately.
            let mut pending_ping_sent: Option<Instant> = None;
            if ws.send(Message::Ping(Vec::new().into())).await.is_ok() {
                pending_ping_sent = Some(Instant::now());
            }

            let mut ping_timer = tokio::time::interval(keepalive);
            ping_timer.tick().await;

            loop {
                tokio::select! {
                    _ = ping_timer.tick() => {
                        if pending_ping_sent.is_some() {
                            // No pong within keepalive interval -> connection dead.
                            let _ = ws.close(None).await;
                            break;
                        }
                        if ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                            break;
                        }
                        pending_ping_sent = Some(Instant::now());
                    }
                    cmd = outbound_rx.recv() => {
                        let Some(cmd) = cmd else { break };
                        match cmd {
                            OutboundCmd::SendBinary(bytes) => {
                                if ws.send(Message::Binary(bytes.into())).await.is_err() {
                                    break;
                                }
                            }
                            OutboundCmd::Close => {
                                let _ = ws.send(Message::Close(Some(CloseFrame {
                                    code: CloseCode::from(CLOSE_NORMAL),
                                    reason: "".into(),
                                }))).await;
                                let _ = ws.close(None).await;
                                break;
                            }
                        }
                    }
                    incoming = ws.next() => {
                        let Some(msg_res) = incoming else { break };
                        let Ok(msg) = msg_res else { break };
                        match msg {
                            Message::Text(txt) => {
                                if let Ok(val) = serde_json::from_str::<Value>(txt.as_str())
                                    && let Some(req_id) = val.get("id").and_then(Value::as_u64)
                                {
                                    let waiter = task_pending
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .remove(&req_id);
                                    if let Some(tx) = waiter {
                                        let _ = tx.send(Ok(val));
                                    }
                                }
                            }
                            Message::Ping(p) => {
                                if ws.send(Message::Pong(p)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Pong(_) => {
                                if let Some(sent_at) = pending_ping_sent.take() {
                                    let rtt_ms = sent_at.elapsed().as_secs_f64() * 1000.0;
                                    *task_latency
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                        Some(rtt_ms);
                                    task_beats.fetch_add(1, Ordering::AcqRel);
                                    signal.notify_one();
                                }
                            }
                            Message::Close(frame) => {
                                if let Some(cf) = frame {
                                    let code: u16 = cf.code.into();
                                    task_close_code.store(code, Ordering::Release);
                                }
                                break;
                            }
                            Message::Binary(_) | Message::Frame(_) => {}
                        }
                    }
                }
            }

            task_alive.store(false, Ordering::Release);
            signal.notify_one();
            let mut guard = task_pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (_, tx) in guard.drain() {
                let _ = tx.send(Err(RemoteError::ConnectionLost {
                    sent: true,
                    message: format!("Lost the connection to {task_where}."),
                }));
            }
        });

        Ok(Self {
            host_name,
            where_str,
            via_tailscale,
            tracks_recording: options.reports_recording
                && reply
                    .pointer("/capabilities/recording_activity")
                    .and_then(Value::as_bool)
                    == Some(true),
            ready: reply,
            outbound: outbound_tx,
            pending,
            next_id: AtomicU64::new(1),
            alive,
            close_code,
            beats,
            link_changed,
            latency_ms,
            io_task: Mutex::new(Some(io_task)),
        })
    }

    #[must_use]
    pub fn ready(&self) -> &Value {
        &self.ready
    }

    #[must_use]
    pub fn where_str(&self) -> &str {
        &self.where_str
    }

    #[must_use]
    pub fn via_tailscale(&self) -> bool {
        self.via_tailscale
    }

    #[must_use]
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// The speech worker is the only listener. A permit covers changes that
    /// arrive during a request, including the first pong right after `ready`.
    pub(crate) async fn link_changed(&self) {
        if self.alive() {
            self.link_changed.notified().await;
        }
    }

    #[must_use]
    pub fn beats(&self) -> u64 {
        self.beats.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn latency_ms(&self) -> Option<f64> {
        *self
            .latency_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn closed_for_engine_change(&self) -> bool {
        self.close_code.load(Ordering::Acquire) == CLOSE_ENGINE_CHANGED
    }

    /// Sends one binary request frame and awaits its JSON reply envelope.
    pub async fn request(
        &self,
        op: &str,
        extra_fields: Value,
        payload: &[u8],
        timeout: Option<Duration>,
    ) -> Result<Value, RemoteError> {
        self.request_timed(op, extra_fields, payload, timeout)
            .await
            .map(|(result, _)| result)
    }

    pub(crate) async fn request_timed(
        &self,
        op: &str,
        extra_fields: Value,
        payload: &[u8],
        timeout: Option<Duration>,
    ) -> Result<(Value, Option<f64>), RemoteError> {
        if !self.alive() {
            return Err(RemoteError::ConnectionLost {
                sent: false,
                message: format!("Lost the connection to {}.", self.where_str),
            });
        }

        let id = self.next_id.fetch_add(1, Ordering::AcqRel);
        let mut header = Map::new();
        header.insert("id".to_owned(), json!(id));
        header.insert("op".to_owned(), Value::String(op.to_owned()));
        if let Value::Object(map) = extra_fields {
            for (k, v) in map {
                header.insert(k, v);
            }
        }
        let frame = pack_payload_request(&Value::Object(header), payload)?;
        let (tx, rx) = oneshot::channel();
        {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, tx);
        }

        let _waiting = PendingReply {
            pending: self.pending.clone(),
            id,
        };
        if self.outbound.send(OutboundCmd::SendBinary(frame)).is_err() {
            return Err(RemoteError::ConnectionLost {
                sent: false,
                message: format!("Lost the connection to {}.", self.where_str),
            });
        }

        let wait = timeout.unwrap_or(Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_S));
        let reply = match tokio::time::timeout(wait, rx).await {
            Ok(Ok(Ok(val))) => val,
            Ok(Ok(Err(err))) => return Err(err),
            Ok(Err(_)) => {
                return Err(RemoteError::ConnectionLost {
                    sent: true,
                    message: format!("Lost the connection to {}.", self.where_str),
                });
            }
            Err(_) => {
                self.close();
                return Err(RemoteError::Timeout(format!(
                    "The remote engine on {} timed out; the connection was closed.",
                    self.where_str
                )));
            }
        };

        if let Some(error_text) = reply.get("error").and_then(Value::as_str) {
            let code = reply.get("code").and_then(Value::as_str).map(str::to_owned);
            let retry_after_ms = reply.get("retry_after_ms").and_then(Value::as_u64);
            if code.as_deref() == Some("engine_changed") {
                self.close_code
                    .store(CLOSE_ENGINE_CHANGED, Ordering::Release);
                self.close();
                return Err(RemoteError::ConnectionLost {
                    sent: true,
                    message: error_text.to_owned(),
                });
            }
            return Err(RemoteError::Request {
                code,
                message: error_text.to_owned(),
                retry_after_ms,
            });
        }

        let host_s = reply
            .get("host_ms")
            .and_then(Value::as_f64)
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
            .map(|ms| ms / 1000.0);
        Ok((
            reply.get("result").cloned().unwrap_or_else(|| json!({})),
            host_s,
        ))
    }

    /// Sends mono 16 kHz `f32` audio encoded as 16-bit LE PCM to `op: "transcribe"`.
    pub async fn transcribe(
        &self,
        pcm_16k: &[f32],
        language: Option<&str>,
        phrases: &[String],
        timeout: Option<Duration>,
    ) -> Result<Value, RemoteError> {
        let fields = Self::transcription_fields(language, phrases);
        let pcm = encode_audio(pcm_16k);
        self.request("transcribe", fields, &pcm, timeout).await
    }

    pub(crate) fn transcription_fields(language: Option<&str>, phrases: &[String]) -> Value {
        let mut fields = Map::new();
        fields.insert(
            "language".to_owned(),
            match language {
                Some(lang) if !lang.is_empty() => Value::String(lang.to_owned()),
                _ => Value::Null,
            },
        );
        if !phrases.is_empty() {
            fields.insert("phrases".to_owned(), json!(phrases));
        }
        Value::Object(fields)
    }

    /// Queries the host's active engine description.
    pub async fn describe(&self) -> Result<Value, RemoteError> {
        self.request("describe", json!({}), &[], None).await
    }

    /// Sends a `configure_runtime` request to the host.
    pub async fn configure_runtime(
        &self,
        family: &str,
        model: &str,
        settings: Value,
    ) -> Result<Value, RemoteError> {
        self.request(
            "configure_runtime",
            json!({
                "family": family,
                "model": model,
                "settings": settings,
            }),
            &[],
            None,
        )
        .await
    }

    /// Sends a `select_model` request to the host.
    pub async fn select_model(
        &self,
        family: &str,
        model: &str,
        device: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let mut fields = Map::new();
        fields.insert("family".to_owned(), Value::String(family.to_owned()));
        fields.insert("model".to_owned(), Value::String(model.to_owned()));
        if let Some(d) = device {
            fields.insert("device".to_owned(), Value::String(d.to_owned()));
        }
        self.request("select_model", Value::Object(fields), &[], None)
            .await
    }

    /// Sends `recording_begin` or `recording_end` with a 32-hex recording ID.
    pub async fn recording_activity(
        &self,
        op: &str,
        recording_id: &str,
    ) -> Result<Value, RemoteError> {
        self.recording_activity_with_timeout(op, recording_id, Duration::from_millis(750))
            .await
    }

    pub(crate) async fn recording_activity_with_timeout(
        &self,
        op: &str,
        recording_id: &str,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        self.request(
            op,
            json!({"recording_id": recording_id}),
            &[],
            Some(timeout),
        )
        .await
    }

    /// Sends an MCP session request (`mcp_state` or `mcp_configure`).
    pub async fn mcp_request(
        &self,
        op: &str,
        settings: Option<Value>,
    ) -> Result<Value, RemoteError> {
        let fields = match settings {
            Some(s) => json!({"settings": s}),
            None => json!({}),
        };
        self.request(op, fields, &[], None).await
    }

    /// Closes the connection gracefully.
    pub fn close(&self) {
        self.alive.store(false, Ordering::Release);
        self.link_changed.notify_one();
        let _ = self.outbound.send(OutboundCmd::Close);
    }
}

impl Drop for RemoteConnection {
    fn drop(&mut self) {
        self.close();
        if let Some(task) = self
            .io_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

// ---------------------------------------------------------------------------
// Direct History Channel Client (`purpose: "history"`)
// ---------------------------------------------------------------------------

/// Client-side direct history channel responder connecting with `purpose: "history"` and
/// answering host `history_query` frames via [`PeerHistorySessionStore`].
pub struct HistoryChannelClient {
    stop_tx: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl HistoryChannelClient {
    /// Connects to `pairing` with `purpose: "history"`, verifies `capabilities.client_history`,
    /// and starts serving queries against `store` for `device_id`.
    pub async fn connect(
        pairing: &ClientPairing,
        token: &str,
        device_id: String,
        history_enabled: bool,
        store: Arc<PeerHistorySessionStore>,
    ) -> Result<Self, RemoteError> {
        let (mut conn, _) = RemoteConnectOptions::default().open_paired(pairing).await?;

        let hello = dumps_default(&json!({
            "type": "hello",
            "protocol": PROTOCOL_VERSION,
            "token": token,
            "purpose": "history",
            "history_enabled": history_enabled,
        }))?;
        conn.stream
            .send(Message::Text(hello.into()))
            .await
            .map_err(|e| RemoteError::WebSocket(e.to_string()))?;

        let ready =
            read_json_text(&mut conn.stream, Duration::from_secs(HANDSHAKE_TIMEOUT_S)).await?;
        let supports_history = ready
            .get("capabilities")
            .and_then(|c| c.get("client_history"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if ready.get("type").and_then(Value::as_str) != Some("ready") || !supports_history {
            let _ = conn.stream.close(None).await;
            return Err(RemoteError::Protocol(
                "Host does not support direct client history.".to_owned(),
            ));
        }

        let (stop_tx, mut stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut ws = conn.stream;
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = ws.close(None).await;
                        break;
                    }
                    incoming = ws.next() => {
                        let Some(Ok(msg)) = incoming else { break };
                        match msg {
                            Message::Text(txt) => {
                                if txt.len() > 65_536 {
                                    break;
                                }
                                let Ok(q) = serde_json::from_str::<Value>(txt.as_str()) else {
                                    break;
                                };
                                if q.get("type").and_then(Value::as_str) != Some("history_query") {
                                    break;
                                }
                                let Some(qid) = q.get("id").and_then(Value::as_str) else {
                                    break;
                                };
                                let op = q.get("operation").and_then(Value::as_str).unwrap_or("");
                                let params = q.get("params").cloned().unwrap_or_else(|| json!({}));
                                let response = match store.query(&device_id, op, &params) {
                                    Ok(res) => json!({
                                        "result": res,
                                        "type": "history_result",
                                        "id": qid,
                                    }),
                                    Err(code) => json!({
                                        "error": code,
                                        "type": "history_result",
                                        "id": qid,
                                    }),
                                };
                                let mut serialized = dumps_default(&response).unwrap_or_default();
                                if serialized.len() > MAX_MESSAGE_BYTES {
                                    serialized = dumps_default(&json!({
                                        "type": "history_result",
                                        "id": qid,
                                        "error": "unavailable",
                                    }))
                                    .unwrap_or_default();
                                }
                                if ws.send(Message::Text(serialized.into())).await.is_err() {
                                    break;
                                }
                            }
                            Message::Ping(p) => {
                                if ws.send(Message::Pong(p)).await.is_err() {
                                    break;
                                }
                            }
                            Message::Pong(_) => {}
                            Message::Close(_) | Message::Binary(_) | Message::Frame(_) => break,
                        }
                    }
                }
            }
        });

        Ok(Self {
            stop_tx: Some(stop_tx),
            task: Some(task),
        })
    }

    pub async fn stop(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for HistoryChannelClient {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
