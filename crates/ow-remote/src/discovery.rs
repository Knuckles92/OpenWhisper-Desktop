//! UDP `OWHISPER?1` LAN discovery framing, rate-limited responder, async scanner, and
//! Tailscale peer discovery / `whois --json` parsing.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::net::UdpSocket;
use tokio::sync::watch;

use crate::RemoteError;
use crate::reachability::{is_private_ip, is_tailscale_ip, unwrap_v4_mapped};
use crate::wire::{
    DISCOVERY_NONCE_BYTES, MAX_NAME, PROTOCOL_VERSION, QUERY_BYTES, QUERY_MAGIC, REPLY_MAGIC,
    REPLY_SHORT_NAME, clean_name, dumps_compact, format_address, hex_encode_lower,
};

/// Maximum number of LAN subnets scanned by `sweep_addresses`.
pub const SWEEP_NETWORKS: usize = 2;

/// What Tailscale `whois` reports as the owner of a tagged (server) node.
pub const TAGGED_OWNER: &str = "tagged-devices";

/// Per-sender discovery reply cap per 10-second window.
const MAX_REPLIES_PER_SENDER: usize = 20;

/// Global discovery reply cap per 10-second window.
const MAX_REPLIES_GLOBAL: usize = 200;

/// Sliding rate-limit window duration for UDP discovery replies.
const RATE_WINDOW: Duration = Duration::from_secs(10);

/// Maximum tracked senders in the discovery rate limiter before pruning empty entries.
const MAX_TRACKED_SENDERS: usize = 1024;

/// A remote OpenWhisper host discovered via UDP `OWHISPER?1` or LAN sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LanHost {
    pub address: String,
    pub port: u16,
    pub host_name: String,
    pub fingerprint: String,
    pub engine: Value,
    pub protocol: i64,
    pub approval: bool,
}

impl LanHost {
    #[must_use]
    pub fn where_str(&self) -> String {
        format_address(&self.address, self.port)
    }

    #[must_use]
    pub fn compatible(&self) -> bool {
        self.protocol == i64::from(PROTOCOL_VERSION)
    }
}

/// Information provided by a sharing host to answer `OWHISPER?1` discovery queries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveryHostInfo {
    pub name: String,
    pub port: u16,
    pub fingerprint: String,
    pub approval: bool,
    pub engine: Value,
}

/// A local network interface card used to compute broadcast and LAN sweep targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanCard {
    pub address: String,
    pub prefix: u8,
    pub lan: bool,
    pub is_private: bool,
}

/// Builds a 512-byte `OWHISPER?1` UDP discovery query datagram for `nonce`.
#[must_use]
pub fn make_query(nonce: &[u8]) -> Vec<u8> {
    let mut query = Vec::with_capacity(QUERY_BYTES.max(QUERY_MAGIC.len() + nonce.len()));
    query.extend_from_slice(QUERY_MAGIC);
    query.extend_from_slice(nonce);
    if query.len() < QUERY_BYTES {
        query.resize(QUERY_BYTES, 0);
    }
    query
}

/// Parses a UDP discovery query datagram, returning its 16-byte nonce if valid.
#[must_use]
pub fn parse_query(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < QUERY_BYTES || !data.starts_with(QUERY_MAGIC) {
        return None;
    }
    let start = QUERY_MAGIC.len();
    let end = start + DISCOVERY_NONCE_BYTES;
    if data.len() < end {
        return None;
    }
    Some(data[start..end].to_vec())
}

/// Encodes an `OWHISPER!1` UDP discovery reply guaranteed to fit within 512 bytes.
///
/// Applies OpenWhisper's exact 3-stage trim if the full payload exceeds 512 bytes:
/// 1. Full engine summary (`label`, `device`, `available`, `family`)
/// 2. Minimal engine summary (`{"available": ...}`)
/// 3. Truncated host name (`<= 16` chars)
///
/// Returns `None` if it still exceeds 512 bytes.
#[must_use]
pub fn encode_reply(nonce: &[u8], info: &DiscoveryHostInfo) -> Option<Vec<u8>> {
    let engine_obj = info.engine.as_object();
    let engine_field = |k: &str| -> Value {
        engine_obj
            .and_then(|m| m.get(k))
            .cloned()
            .unwrap_or(Value::Null)
    };

    let full_name: String = info.name.chars().take(MAX_NAME).collect();
    let mut summary = Map::new();
    for key in ["label", "device", "available", "family"] {
        summary.insert(key.to_owned(), engine_field(key));
    }

    let mut reply = Map::new();
    reply.insert("n".to_owned(), Value::String(hex_encode_lower(nonce)));
    reply.insert("name".to_owned(), Value::String(full_name));
    reply.insert("port".to_owned(), json!(info.port));
    reply.insert("fp".to_owned(), Value::String(info.fingerprint.clone()));
    reply.insert("protocol".to_owned(), json!(PROTOCOL_VERSION));
    reply.insert("approval".to_owned(), Value::Bool(info.approval));
    reply.insert("engine".to_owned(), Value::Object(summary));

    for trim in 0..=2 {
        if trim == 1 {
            reply.insert(
                "engine".to_owned(),
                json!({"available": engine_field("available")}),
            );
        } else if trim == 2 {
            let shortened: String = reply
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(REPLY_SHORT_NAME)
                .collect();
            reply.insert("name".to_owned(), Value::String(shortened));
        }
        let body = dumps_compact(&Value::Object(reply.clone())).ok()?;
        let mut datagram = Vec::with_capacity(REPLY_MAGIC.len() + body.len());
        datagram.extend_from_slice(REPLY_MAGIC);
        datagram.extend_from_slice(body.as_bytes());
        if datagram.len() <= QUERY_BYTES {
            return Some(datagram);
        }
    }
    None
}

fn parse_python_int(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    Some(f.trunc() as i64)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn python_truthy(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Parses an IP address string matching Python's `ipaddress.ip_address` (no surrounding
/// whitespace trimming, supports IPv6 `%scope` suffixes, rejects IPv4 scope suffixes).
pub(crate) fn parse_ip_strict(address: &str) -> Option<IpAddr> {
    if address.is_empty() || address.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((addr_part, scope)) = address.split_once('%') {
        if !addr_part.contains(':') || scope.is_empty() || scope.contains('%') {
            return None;
        }
        addr_part.parse::<std::net::Ipv6Addr>().ok().map(IpAddr::V6)
    } else {
        address.parse::<IpAddr>().ok()
    }
}

/// Parses and validates an `OWHISPER!1` UDP discovery reply against the expected `nonce`.
#[must_use]
pub fn parse_reply(data: &[u8], nonce: &[u8], sender_address: &str) -> Option<LanHost> {
    if !data.starts_with(REPLY_MAGIC) {
        return None;
    }
    let text = std::str::from_utf8(&data[REPLY_MAGIC.len()..]).ok()?;
    let reply: Value = serde_json::from_str(text).ok()?;
    let obj = reply.as_object()?;

    let expected_nonce = hex_encode_lower(nonce);
    if obj.get("n").and_then(Value::as_str) != Some(expected_nonce.as_str()) {
        return None;
    }

    let fp = obj.get("fp").and_then(Value::as_str)?;
    if fp.len() != 64 || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    // Port must be an integer (never a boolean or float or string) in 1..=65535.
    let port_val = obj.get("port")?;
    if port_val.is_boolean() {
        return None;
    }
    let port_i64 = port_val.as_i64()?;
    if !(1..=65535).contains(&port_i64) {
        return None;
    }

    // Missing "protocol" defaults to 0; explicit non-integer-coercible value (e.g. null/"x") fails.
    let protocol = match obj.get("protocol") {
        None => 0,
        Some(v) => parse_python_int(v)?,
    };

    let raw_name = match obj.get("name") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let cleaned = clean_name(&raw_name);
    let host_name = if cleaned.is_empty() {
        sender_address.to_owned()
    } else {
        cleaned
    };

    let engine = obj
        .get("engine")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let approval = obj.get("approval").is_some_and(python_truthy);

    Some(LanHost {
        address: sender_address.to_owned(),
        port: port_i64 as u16,
        host_name,
        fingerprint: fp.to_ascii_uppercase(),
        engine,
        protocol,
        approval,
    })
}

/// Returns `true` when `address` is allowed to query UDP discovery or initiate approval pairing:
/// private, link-local, loopback, or IPv4 `100.64.0.0/10` (Tailscale); never multicast or
/// unspecified.
#[must_use]
pub fn allowed_sender(address: &str) -> bool {
    let Some(parsed) = parse_ip_strict(address) else {
        return false;
    };
    let plain = unwrap_v4_mapped(parsed);
    if plain.is_multicast() || plain.is_unspecified() {
        return false;
    }
    if is_private_ip(plain) {
        return true;
    }
    // Python `ipaddress` additionally marks RFC 2544 benchmark (198.18.0.0/15),
    // IETF protocol assignments (192.0.0.0/24), limited broadcast (255.255.255.255),
    // and IPv6 documentation (2001:db8::/32) as private.
    match plain {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            (a == 198 && (b == 18 || b == 19))
                || (a == 192 && b == 0 && c == 0)
                || (a == 255 && b == 255 && c == 255 && d == 255)
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            segs[0] == 0x2001 && segs[1] == 0x0db8
        }
    }
}

/// Returns `true` if `address` is a Tailscale IPv4 (`100.64.0.0/10`) or IPv6
/// (`fd7a:115c:a1e0::/48`) address.
#[must_use]
pub fn is_tailscale_address(address: &str) -> bool {
    parse_ip_strict(address).is_some_and(is_tailscale_ip)
}

/// Computes directed broadcast targets for private LAN cards (prefix 8..=30) followed by
/// `255.255.255.255`.
#[must_use]
pub fn broadcast_targets(cards: &[LanCard]) -> Vec<String> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    for card in cards {
        if !card.lan || !card.is_private || !(8..=30).contains(&card.prefix) {
            continue;
        }
        let Ok(v4) = card.address.parse::<Ipv4Addr>() else {
            continue;
        };
        let bits = u32::from(v4);
        let mask = !0u32 << (32 - u32::from(card.prefix));
        let bcast = Ipv4Addr::from(bits | !mask).to_string();
        if seen.insert(bcast.clone()) {
            targets.push(bcast);
        }
    }
    if seen.insert("255.255.255.255".to_owned()) {
        targets.push("255.255.255.255".to_owned());
    }
    targets
}

/// Computes candidate peer IPv4 addresses for up to [`SWEEP_NETWORKS`] private LAN subnets
/// (prefix clamped to >= `/24`), excluding the local card's own address.
#[must_use]
pub fn sweep_addresses(cards: &[LanCard]) -> Vec<String> {
    let mut networks: Vec<(u32, u8)> = Vec::new();
    let mut addresses = Vec::new();
    let mut seen = HashSet::new();

    for card in cards {
        if !card.lan || !card.is_private {
            continue;
        }
        let Ok(v4) = card.address.parse::<Ipv4Addr>() else {
            continue;
        };
        let prefix = if card.prefix == 0 {
            24
        } else {
            card.prefix.clamp(24, 32)
        };
        let mask = if prefix == 0 {
            0u32
        } else {
            !0u32 << (32 - u32::from(prefix))
        };
        let network = u32::from(v4) & mask;
        if networks.contains(&(network, prefix)) {
            continue;
        }
        networks.push((network, prefix));

        let last = network | !mask;
        let (first, end) = if prefix < 31 {
            (network + 1, last - 1)
        } else {
            (network, last)
        };
        for ip_bits in first..=end {
            let text = Ipv4Addr::from(ip_bits).to_string();
            if text != card.address && seen.insert(text.clone()) {
                addresses.push(text);
            }
        }
        if networks.len() >= SWEEP_NETWORKS {
            break;
        }
    }
    addresses
}

// ---------------------------------------------------------------------------
// UDP Discovery Responder & Scanner
// ---------------------------------------------------------------------------

/// Provider callback invoked by [`DiscoveryResponder`] to build the current host info.
pub type DiscoveryInfoProvider = Arc<dyn Fn() -> DiscoveryHostInfo + Send + Sync>;

/// Async UDP `OWHISPER?1` discovery responder with per-sender and global rate limiting.
pub struct DiscoveryResponder {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl DiscoveryResponder {
    /// Binds a UDP socket on `bind_addr` (use `127.0.0.1:0` in tests, `0.0.0.0:47821` in
    /// production) and starts answering `OWHISPER?1` queries.
    pub async fn start(
        bind_addr: SocketAddr,
        info_provider: DiscoveryInfoProvider,
    ) -> Result<Self, RemoteError> {
        let socket = UdpSocket::bind(bind_addr).await.map_err(|err| {
            RemoteError::Discovery(format!("UDP port {} is in use ({err})", bind_addr.port()))
        })?;
        let local_addr = socket.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let mut global_times: VecDeque<Instant> = VecDeque::new();
            let mut sender_times: HashMap<IpAddr, VecDeque<Instant>> = HashMap::new();

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    recv = socket.recv_from(&mut buf) => {
                        let Ok((n, peer)) = recv else {
                            continue;
                        };
                        let peer_ip_str = peer.ip().to_string();
                        if !allowed_sender(&peer_ip_str) {
                            continue;
                        }
                        let Some(nonce) = parse_query(&buf[..n]) else {
                            continue;
                        };

                        let now = Instant::now();
                        while global_times.front().is_some_and(|t| now.duration_since(*t) > RATE_WINDOW) {
                            global_times.pop_front();
                        }
                        if global_times.len() >= MAX_REPLIES_GLOBAL {
                            continue;
                        }

                        if sender_times.len() > MAX_TRACKED_SENDERS {
                            sender_times.retain(|_, q| {
                                while q.front().is_some_and(|t| now.duration_since(*t) > RATE_WINDOW) {
                                    q.pop_front();
                                }
                                !q.is_empty()
                            });
                        }

                        let per_sender = sender_times.entry(peer.ip()).or_default();
                        while per_sender.front().is_some_and(|t| now.duration_since(*t) > RATE_WINDOW) {
                            per_sender.pop_front();
                        }
                        if per_sender.len() >= MAX_REPLIES_PER_SENDER {
                            continue;
                        }

                        let info = info_provider();
                        if let Some(reply) = encode_reply(&nonce, &info) {
                            global_times.push_back(now);
                            per_sender.push_back(now);
                            let _ = socket.send_to(&reply, peer).await;
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx,
            task: Some(task),
        })
    }

    /// Returns the actual bound local socket address (useful with ephemeral port `0`).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Stops the responder and awaits background task exit.
    pub async fn stop(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for DiscoveryResponder {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Sends `OWHISPER?1` queries to `targets` and collects validated unique hosts (keyed by uppercase
/// certificate fingerprint) until `listen_duration` elapses or `stop_on_fingerprint` matches.
pub async fn discover_hosts(
    targets: &[SocketAddr],
    listen_duration: Duration,
    stop_on_fingerprint: Option<&str>,
) -> Result<Vec<LanHost>, RemoteError> {
    Ok(
        discover_timed(targets, listen_duration, stop_on_fingerprint)
            .await?
            .into_iter()
            .map(|(host, _)| host)
            .collect(),
    )
}

// Local peers use the real protocol without opening a receive socket on the LAN.
fn discovery_bind_ip(targets: &[SocketAddr]) -> IpAddr {
    let local = targets.iter().all(|addr| addr.ip().is_loopback());
    match (targets.iter().all(SocketAddr::is_ipv4), local) {
        (true, true) => Ipv4Addr::LOCALHOST.into(),
        (false, true) => Ipv6Addr::LOCALHOST.into(),
        (true, false) => Ipv4Addr::UNSPECIFIED.into(),
        (false, false) => Ipv6Addr::UNSPECIFIED.into(),
    }
}

pub(crate) async fn discover_timed(
    targets: &[SocketAddr],
    listen_duration: Duration,
    stop_on_fingerprint: Option<&str>,
) -> Result<Vec<(LanHost, Duration)>, RemoteError> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let bind_ip = discovery_bind_ip(targets);
    let socket = UdpSocket::bind((bind_ip, 0)).await?;
    if !bind_ip.is_loopback() {
        socket.set_broadcast(true)?;
    }

    let mut nonce = [0u8; DISCOVERY_NONCE_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let query = make_query(&nonce);

    let wanted_fp = stop_on_fingerprint.map(str::to_ascii_uppercase);
    let started = tokio::time::Instant::now();
    let deadline = started + listen_duration;
    let mut found = BTreeMap::new();
    let mut buf = [0u8; 2048];

    // A dropped first broadcast is common on Wi-Fi. Keep one nonce and reply
    // socket for all three sends so replies from earlier attempts still count.
    for until in [
        started + Duration::from_millis(300),
        started + Duration::from_millis(700),
        deadline,
    ] {
        let until = deadline.min(until);
        let sent = tokio::time::Instant::now();
        if sent >= deadline {
            break;
        }
        for &target in targets {
            let _ = socket.send_to(&query, target).await;
        }
        while tokio::time::Instant::now() < until {
            match tokio::time::timeout_at(until, socket.recv_from(&mut buf)).await {
                Ok(Ok((n, peer))) => {
                    if let Some(host) = parse_reply(&buf[..n], &nonce, &peer.ip().to_string()) {
                        let fp = host.fingerprint.clone();
                        found.entry(fp.clone()).or_insert((host, sent.elapsed()));
                        if wanted_fp.as_deref() == Some(fp.as_str()) {
                            return Ok(found.into_values().collect());
                        }
                    }
                }
                // Windows can report an ICMP port unreachable from one address
                // on this shared UDP socket while other hosts are still answering.
                Ok(Err(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    continue;
                }
                Ok(Err(e)) => return Err(e.into()),
                Err(_) => break,
            }
        }
        if until == deadline {
            break;
        }
    }
    Ok(found.into_values().collect())
}

// ---------------------------------------------------------------------------
// Tailscale Status & Whois Parsing
// ---------------------------------------------------------------------------

/// Verified identity of a Tailscale peer from `tailscale whois --json <addr>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscalePeerIdentity {
    pub name: String,
    pub owner: String,
    pub tagged: bool,
}

/// A peer node returned by `tailscale status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub name: String,
    pub dns_name: String,
    pub ip: String,
    pub online: bool,
    pub owner: String,
    pub tagged: bool,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub mine: bool,
}

impl TailscalePeer {
    /// Returns `true` if this peer runs a desktop OS (`windows`, `linux`, or `macos`).
    #[must_use]
    pub fn is_desktop(&self) -> bool {
        matches!(
            self.os.to_ascii_lowercase().as_str(),
            "windows" | "linux" | "macos"
        )
    }
}

/// Parsed snapshot of `tailscale status --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleStatus {
    /// `"running"`, `"stopped"`, `"needs_login"`, `"starting"`, `"not_installed"`, `"unavailable"`.
    pub state: String,
    pub detail: String,
    pub self_ip: String,
    pub self_name: String,
    #[serde(default)]
    pub dns_name: String,
    #[serde(default)]
    pub tailnet: String,
    pub owner: String,
    pub peers: Vec<TailscalePeer>,
}

impl TailscaleStatus {
    /// Returns `true` when the Tailscale daemon is in the `"running"` state.
    #[must_use]
    pub fn running(&self) -> bool {
        self.state == "running"
    }
}

fn first_ipv4_from_tailscale_ips(val: Option<&Value>) -> String {
    let Some(items) = val.and_then(Value::as_array) else {
        return String::new();
    };
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let host_part = raw.split('/').next().unwrap_or("");
        if host_part.parse::<Ipv4Addr>().is_ok() {
            return host_part.to_owned();
        }
    }
    String::new()
}

fn short_tailscale_name(dns_name: &str, host_name: &str, fallback: &str) -> String {
    let dns = dns_name.trim_end_matches('.');
    if let Some(first) = dns.split('.').next()
        && !first.is_empty()
    {
        return first.to_owned();
    }
    if !host_name.is_empty() {
        return host_name.to_owned();
    }
    fallback.to_owned()
}

fn user_id_key(val: Option<&Value>) -> Option<String> {
    match val {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(if *b { "True" } else { "False" }.to_owned()),
        Some(_) => None,
    }
}

/// Parses `tailscale whois --json <address>` output.
///
/// Mirrors OpenWhisper's `tailscale.py` / `fiorivoce_cpp`'s `parse_whois`:
/// - Non-Tailscale `address` returns `None`.
/// - `name`: `Node.ComputedName`, else first label of `Node.Name`, else `address`
/// - `tagged`: true when `Node.Tags` is non-empty (array or truthy non-empty string) or
///   `UserProfile.LoginName == "tagged-devices"`
/// - `owner`: empty when tagged, otherwise `UserProfile.LoginName`
#[must_use]
pub fn parse_tailscale_whois(data: &Value, address: &str) -> Option<TailscalePeerIdentity> {
    if !is_tailscale_address(address) {
        return None;
    }
    let obj = data.as_object()?;
    let node = obj.get("Node").and_then(Value::as_object);
    let profile = obj.get("UserProfile").and_then(Value::as_object);

    let raw_owner = profile
        .and_then(|p| p.get("LoginName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let has_tags = node.and_then(|n| n.get("Tags")).is_some_and(python_truthy);

    let tagged = has_tags || raw_owner == TAGGED_OWNER;

    let computed = node
        .and_then(|n| n.get("ComputedName"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let name = if !computed.is_empty() {
        computed.to_owned()
    } else {
        let dns = node
            .and_then(|n| n.get("Name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('.');
        let label = dns.split('.').next().unwrap_or("");
        if label.is_empty() {
            address.to_owned()
        } else {
            label.to_owned()
        }
    };

    Some(TailscalePeerIdentity {
        name,
        owner: if tagged { String::new() } else { raw_owner },
        tagged,
    })
}

/// Parses `tailscale status --json` output into a [`TailscaleStatus`].
#[must_use]
pub fn parse_tailscale_status(data: &Value) -> TailscaleStatus {
    let Some(obj) = data.as_object() else {
        return TailscaleStatus {
            state: "unavailable".to_owned(),
            detail: "Tailscale's answer was unreadable".to_owned(),
            self_ip: String::new(),
            self_name: String::new(),
            dns_name: String::new(),
            tailnet: String::new(),
            owner: String::new(),
            peers: Vec::new(),
        };
    };

    let backend_state = obj
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("");
    let state = match backend_state {
        "Running" => "running",
        "Stopped" => "stopped",
        "NeedsLogin" | "NeedsMachineAuth" => "needs_login",
        "Starting" | "NoState" => "starting",
        _ => "unavailable",
    }
    .to_owned();

    let users = obj.get("User").and_then(Value::as_object);
    let lookup_login = |uid: Option<&Value>| -> String {
        let Some(key) = user_id_key(uid) else {
            return String::new();
        };
        users
            .and_then(|u| u.get(&key))
            .and_then(Value::as_object)
            .and_then(|p| p.get("LoginName"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };

    let self_node = obj.get("Self").and_then(Value::as_object);
    let self_ip = first_ipv4_from_tailscale_ips(self_node.and_then(|s| s.get("TailscaleIPs")));
    let self_dns = self_node
        .and_then(|s| s.get("DNSName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('.')
        .to_owned();
    let self_host = self_node
        .and_then(|s| s.get("HostName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let self_name = short_tailscale_name(&self_dns, &self_host, "");
    let tailnet = obj
        .get("CurrentTailnet")
        .and_then(Value::as_object)
        .and_then(|t| t.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let self_tagged = self_node
        .and_then(|s| s.get("Tags"))
        .is_some_and(python_truthy);
    let raw_owner = lookup_login(self_node.and_then(|s| s.get("UserID")));
    let owner = if self_tagged || raw_owner == TAGGED_OWNER {
        String::new()
    } else {
        raw_owner
    };

    let mut peers = Vec::new();
    if let Some(peer_map) = obj.get("Peer").and_then(Value::as_object) {
        for peer_val in peer_map.values() {
            let Some(peer) = peer_val.as_object() else {
                continue;
            };
            let ip = first_ipv4_from_tailscale_ips(peer.get("TailscaleIPs"));
            if ip.is_empty() {
                continue;
            }
            let dns_name = peer
                .get("DNSName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned();
            let host_name = peer
                .get("HostName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = short_tailscale_name(&dns_name, &host_name, &ip);
            let os = peer
                .get("OS")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let online = peer.get("Online").is_some_and(python_truthy);
            let sharee = peer.get("ShareeNode").is_some_and(python_truthy);
            let tagged_attr = peer.get("Tags").is_some_and(python_truthy);
            let login = lookup_login(peer.get("UserID"));
            let is_tagged = tagged_attr || login == TAGGED_OWNER;
            let peer_owner = if is_tagged { String::new() } else { login };
            let mine = !owner.is_empty() && !is_tagged && !sharee && peer_owner == owner;
            peers.push(TailscalePeer {
                name,
                dns_name,
                ip,
                online,
                owner: peer_owner,
                tagged: is_tagged,
                os,
                mine,
            });
        }
    }

    // Sort stably: owner's own untagged devices first, then case-insensitive by name.
    peers.sort_by(|a, b| {
        (!a.mine)
            .cmp(&(!b.mine))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    TailscaleStatus {
        state,
        detail: String::new(),
        self_ip,
        self_name,
        dns_name: self_dns,
        tailnet,
        owner,
        peers,
    }
}

/// Abstraction over the local `tailscale` CLI (`status --json` and `whois --json`).
#[async_trait::async_trait]
pub trait TailscaleCli: Send + Sync {
    async fn status(&self) -> TailscaleStatus;
    async fn whois(&self, address: &str) -> Option<TailscalePeerIdentity>;
}

/// Deterministic in-memory [`TailscaleCli`] implementation for unit and integration tests.
#[derive(Debug, Clone)]
pub struct FakeTailscaleCli {
    pub status: TailscaleStatus,
    pub whois_map: HashMap<String, TailscalePeerIdentity>,
}

impl Default for FakeTailscaleCli {
    fn default() -> Self {
        Self {
            status: TailscaleStatus {
                state: "not_installed".to_owned(),
                detail: String::new(),
                self_ip: String::new(),
                self_name: String::new(),
                dns_name: String::new(),
                tailnet: String::new(),
                owner: String::new(),
                peers: Vec::new(),
            },
            whois_map: HashMap::new(),
        }
    }
}

#[async_trait::async_trait]
impl TailscaleCli for FakeTailscaleCli {
    async fn status(&self) -> TailscaleStatus {
        self.status.clone()
    }

    async fn whois(&self, address: &str) -> Option<TailscalePeerIdentity> {
        self.whois_map.get(address).cloned()
    }
}

/// Verifies whether a connection between `remote` and `local` belongs to `owner`'s own untagged
/// Tailscale node.
pub async fn own_tailscale_device(
    remote: &str,
    local: &str,
    owner: &str,
    cli: &dyn TailscaleCli,
) -> Option<TailscalePeerIdentity> {
    if owner.is_empty() || !is_tailscale_address(remote) || !is_tailscale_address(local) {
        return None;
    }
    let ip = unwrap_v4_mapped(parse_ip_strict(remote)?).to_string();
    let identity = cli.whois(&ip).await?;
    if identity.tagged || identity.owner != owner {
        return None;
    }
    Some(identity)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_lan_queries_use_a_wildcard_socket() {
        let local = "127.0.0.1:47821".parse().unwrap();
        let local6 = "[::1]:47821".parse().unwrap();
        let lan = "192.168.1.255:47821".parse().unwrap();
        assert_eq!(super::discovery_bind_ip(&[local]), local.ip());
        assert_eq!(super::discovery_bind_ip(&[local6]), local6.ip());
        assert!(super::discovery_bind_ip(&[local, lan]).is_unspecified());
    }

    use super::*;
    use crate::wire::certificate_fingerprint;

    #[test]
    fn query_and_reply_roundtrip_and_truncation() {
        let nonce = [0xABu8; DISCOVERY_NONCE_BYTES];
        let query = make_query(&nonce);
        assert_eq!(query.len(), QUERY_BYTES);
        assert!(query.starts_with(QUERY_MAGIC));
        assert_eq!(parse_query(&query).as_deref(), Some(nonce.as_slice()));
        assert!(parse_query(b"short").is_none());

        let fp = certificate_fingerprint(b"host-cert");
        let info = DiscoveryHostInfo {
            name: "Studio PC".into(),
            port: 47821,
            fingerprint: fp.clone(),
            approval: true,
            engine: json!({
                "label": "Parakeet TDT 0.6B v3",
                "device": "cuda",
                "available": true,
                "family": "parakeet"
            }),
        };
        let encoded = encode_reply(&nonce, &info).expect("encode reply");
        assert!(encoded.len() <= QUERY_BYTES);
        let parsed = parse_reply(&encoded, &nonce, "192.168.1.20").expect("parse reply");
        assert_eq!(parsed.host_name, "Studio PC");
        assert_eq!(parsed.port, 47821);
        assert_eq!(parsed.fingerprint, fp);
        assert!(parsed.approval);
        assert_eq!(parsed.protocol, 1);

        // Wrong nonce is rejected.
        assert!(parse_reply(&encoded, &[0x00; 16], "192.168.1.20").is_none());

        // Oversized engine label triggers trimming and still fits <= 512 bytes.
        let huge = DiscoveryHostInfo {
            name: "A".repeat(60),
            port: 47821,
            fingerprint: fp,
            approval: true,
            engine: json!({
                "label": "X".repeat(450),
                "device": "cuda",
                "available": true,
                "family": "parakeet"
            }),
        };
        let trimmed = encode_reply(&nonce, &huge).expect("trimmed reply");
        assert!(trimmed.len() <= QUERY_BYTES);
        let parsed_trimmed = parse_reply(&trimmed, &nonce, "192.168.1.20").expect("parse trimmed");
        assert_eq!(parsed_trimmed.engine, json!({"available": true}));
    }

    #[tokio::test]
    async fn allowed_sender_and_tailscale_whois_and_status() {
        assert!(allowed_sender("127.0.0.1"));
        assert!(allowed_sender("192.168.1.50"));
        assert!(allowed_sender("100.64.1.2"));
        assert!(allowed_sender("::ffff:192.168.1.5"));
        assert!(!allowed_sender("8.8.8.8"));
        assert!(!allowed_sender("0.0.0.0"));
        assert!(!allowed_sender("224.0.0.1"));

        let whois_doc = json!({
            "Node": {"ComputedName": "laptop-node", "Name": "laptop-node.tailnet.ts.net."},
            "UserProfile": {"LoginName": "alice@example.com"}
        });
        let id = parse_tailscale_whois(&whois_doc, "100.64.0.9").expect("whois");
        assert_eq!(id.name, "laptop-node");
        assert_eq!(id.owner, "alice@example.com");
        assert!(!id.tagged);

        let tagged_doc = json!({
            "Node": {"Name": "srv.tailnet.ts.net.", "Tags": ["tag:server"]},
            "UserProfile": {"LoginName": "tagged-devices"}
        });
        let tagged = parse_tailscale_whois(&tagged_doc, "100.64.0.10").expect("tagged");
        assert_eq!(tagged.name, "srv");
        assert!(tagged.tagged);
        assert!(tagged.owner.is_empty());

        let status_doc = json!({
            "BackendState": "Running",
            "Self": {"HostName": "studio", "TailscaleIPs": ["100.64.0.1"], "UserID": 42},
            "User": {"42": {"LoginName": "alice@example.com"}},
            "Peer": {
                "node1": {
                    "HostName": "laptop",
                    "DNSName": "laptop.tailnet.ts.net.",
                    "TailscaleIPs": ["100.64.0.2"],
                    "Online": true,
                    "UserID": 42
                }
            }
        });
        let st = parse_tailscale_status(&status_doc);
        assert_eq!(st.state, "running");
        assert_eq!(st.owner, "alice@example.com");
        assert_eq!(st.peers.len(), 1);
        assert_eq!(st.peers[0].ip, "100.64.0.2");

        let mut cli = FakeTailscaleCli::default();
        cli.whois_map.insert("100.64.0.2".into(), id);
        assert!(
            own_tailscale_device("100.64.0.2", "100.64.0.1", "alice@example.com", &cli)
                .await
                .is_some()
        );
        assert!(
            own_tailscale_device("127.0.0.1", "100.64.0.1", "alice@example.com", &cli)
                .await
                .is_none()
        );
        assert!(
            own_tailscale_device("100.64.0.2", "100.64.0.1", "bob@example.com", &cli)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn udp_discovery_responder_and_scanner_loopback() {
        let fp = certificate_fingerprint(b"loopback-discovery");
        let info = DiscoveryHostInfo {
            name: "Loopback Studio".into(),
            port: 47821,
            fingerprint: fp.clone(),
            approval: true,
            engine: json!({"label": "Parakeet", "device": "cpu", "available": true, "family": "parakeet"}),
        };
        let responder = DiscoveryResponder::start(
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(move || info.clone()),
        )
        .await
        .expect("start responder");

        let found = discover_hosts(
            &[responder.local_addr()],
            Duration::from_millis(500),
            Some(&fp),
        )
        .await
        .expect("discover");

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].host_name, "Loopback Studio");
        assert_eq!(found[0].fingerprint, fp);

        responder.stop().await;
    }
}
