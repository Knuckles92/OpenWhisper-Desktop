//! MCP Events extension (`events/list`, `events/subscribe`, `events/unsubscribe`) with
//! signed callback challenge verification, SSRF guard, persistence, and signed webhook delivery
//! (`services/agent_mcp/events_ext.py`).

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, TimeZone, Utc};
use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

use crate::hooks::event_bus::{BusEvent, PUBLIC_EVENT_CATALOG, is_public_event_type};
use crate::hooks::models::{
    host_is_private, ip_is_private_or_local, is_loopback_host, is_tailscale_peer_ip,
    is_tailscale_service_ip, validate_url,
};
use crate::hooks::signing::{signed_headers_with_rotation, validate_secret_range};
use crate::hooks::webhooks::{
    CONTENT_TYPE_JSON, HttpRequest, HttpTransport, HttpTransportError, SecretStore,
    parse_retry_after,
};

/// Principal identifier for OpenWhisper's single-tenant MCP bearer token.
pub const MCP_EVENTS_PRINCIPAL: &str = "openwhisper-mcp-token";
/// Credential key prefix for MCP event subscription secrets.
pub const MCP_EVENT_SECRET_PREFIX: &str = "OPENWHISPER_MCP_EVENT_SECRET_";

pub const MAX_SUBSCRIPTIONS: usize = 50;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
pub const REQUEST_TIMEOUT_SECS: f64 = 10.0;
pub const DEFAULT_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub const MIN_TTL_MS: i64 = 60 * 1000;
pub const MAX_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const VERIFY_CACHE_SECS: f64 = 60.0 * 60.0;
pub const ROTATION_WINDOW_SECS: f64 = 10.0 * 60.0;
pub const SECRET_MIN_BYTES: usize = 24;
pub const SECRET_MAX_BYTES: usize = 64;
pub const MAX_VERIFY_REPLY_BYTES: usize = 16 * 1024;

pub const ORIGIN_LOCAL: &str = "local";
pub const ORIGIN_TAILSCALE: &str = "tailscale";

pub const OFF_MESSAGE: &str = "MCP Events is turned off in RustyWhisper Settings > API & MCP.";

// JSON-RPC error codes matching SEP-3415 / ChatGPT MCP Events specification.
pub const ERR_INVALID_PARAMS: i32 = -32602;
pub const ERR_CALLBACK_ENDPOINT: i32 = -32015;
pub const ERR_NOT_FOUND: i32 = -32023;
pub const ERR_FORBIDDEN: i32 = -32024;
pub const ERR_RESOURCE_EXHAUSTED: i32 = -32025;
pub const ERR_UNSUPPORTED: i32 = -32026;

const FILTER_MODES: &[&str] = &[
    "dictation",
    "command",
    "transform",
    "action",
    "walkthrough",
    "file",
];

/// Structured JSON-RPC error returned by `events/*` methods.
#[derive(Debug, Clone, PartialEq)]
pub struct McpEventsError {
    pub code: i32,
    pub message: String,
    pub data: Option<Value>,
}

impl McpEventsError {
    #[must_use]
    pub fn new(code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }

    #[must_use]
    pub fn callback_failed(reason: &str) -> Self {
        Self::new(
            ERR_CALLBACK_ENDPOINT,
            format!("Callback verification failed ({reason})."),
            Some(json!({ "reason": reason })),
        )
    }
}

/// Persisted MCP Events subscription (never includes the signing secret on disk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEventSubscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub arguments: Value,
    pub origin: String,
    pub refresh_before_unix: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(skip)]
    pub last_delivery_at: Option<String>,
    #[serde(skip)]
    pub failed_since: Option<String>,
    #[serde(skip)]
    generation: Uuid,
    #[serde(skip)]
    pub previous_secret: Option<String>,
    #[serde(skip)]
    pub previous_secret_until: Option<Instant>,
}

impl McpEventSubscription {
    fn from_record(record: &Value, principal: &str, legacy: bool) -> Option<Self> {
        let name = record.get("name")?.as_str()?;
        let arguments = normalize_event_arguments(name, record.get("arguments")).ok()?;
        let url = validate_callback_url(record.get("url")?.as_str()?).ok()?;
        let id = subscription_id(principal, &url, name, &arguments);
        if record.get("id")?.as_str()? != id {
            return None;
        }
        let refresh_before_unix = if legacy {
            record.get("refresh_before_unix")?.as_i64()?
        } else {
            parse_mcp_iso(record.get("refresh_before")?.as_str()?)?
        };
        let origin = match record.get("origin").and_then(Value::as_str) {
            Some(ORIGIN_LOCAL) => ORIGIN_LOCAL,
            // Missing or unknown scopes can never grant local permissions.
            _ => ORIGIN_TAILSCALE,
        };
        let created_at = record
            .get("created_at")
            .and_then(Value::as_str)
            .filter(|value| parse_mcp_iso(value).is_some())
            .unwrap_or_default();
        Some(Self {
            id,
            name: name.into(),
            arguments,
            url,
            origin: origin.into(),
            created_at: created_at.into(),
            refresh_before_unix,
            last_error: None,
            last_delivery_at: None,
            failed_since: None,
            generation: Uuid::new_v4(),
            previous_secret: None,
            previous_secret_until: None,
        })
    }

    fn to_record(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "arguments": self.arguments,
            "url": self.url,
            "origin": self.origin,
            "created_at": self.created_at,
            "refresh_before": iso_timestamp(self.refresh_before_unix),
        })
    }

    /// Whether this subscription matches an event's wire payload `data`.
    #[must_use]
    pub fn matches_event(&self, event: &BusEvent) -> bool {
        if event.event_type != self.name {
            return false;
        }
        let Some(args) = self.arguments.as_object() else {
            return true;
        };
        if let Some(wanted_action) = args.get("action_id").and_then(Value::as_str)
            && event.data.get("action_id").and_then(Value::as_str) != Some(wanted_action)
        {
            return false;
        }
        if let Some(wanted_modes) = args.get("modes").and_then(Value::as_array) {
            let mode = event.data.get("mode").and_then(Value::as_str).unwrap_or("");
            if !wanted_modes.iter().any(|m| m.as_str() == Some(mode)) {
                return false;
            }
        }
        true
    }
}

/// Deterministic subscription ID (`"sub_" + sha256(canonical_json)[..32]`).
#[must_use]
pub fn subscription_id(principal: &str, url: &str, name: &str, arguments: &Value) -> String {
    let canonical = json!({
        "arguments": canonicalize_json(arguments),
        "name": name,
        "principal": principal,
        "url": url,
    });
    let serialized = serde_json::to_string(&canonical).unwrap_or_default();
    let digest = ow_core::identity::sha256_hex(serialized.as_bytes());
    format!("sub_{}", &digest[..32])
}

fn canonicalize_json(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

/// Credential key name for one MCP event subscription's secret.
#[must_use]
pub fn mcp_event_secret_name(sub_id: &str) -> String {
    format!("{MCP_EVENT_SECRET_PREFIX}{sub_id}")
}

/// On the wire two installations can have identical subscription IDs. The
/// system keyring is shared, so never rotate or delete another profile's key.
pub fn profile_event_secret_name(store: &Path, sub_id: &str) -> String {
    let scope = ow_core::identity::sha256_hex(store.as_os_str().as_encoded_bytes());
    format!("{MCP_EVENT_SECRET_PREFIX}{}_{sub_id}", &scope[..32])
}

/// Host resolver abstraction for peer SSRF checks (injectable in tests to avoid real DNS).
pub trait HostResolver: Send + Sync {
    fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String>;
    fn is_this_computer(&self, ip: IpAddr) -> bool;
}

/// In-memory [`HostResolver`] for deterministic SSRF tests.
#[derive(Debug, Default, Clone)]
pub struct MapHostResolver {
    hosts: HashMap<String, Vec<IpAddr>>,
    local_ips: Vec<IpAddr>,
}

impl MapHostResolver {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, host: impl Into<String>, ips: Vec<IpAddr>) {
        self.hosts.insert(host.into().to_ascii_lowercase(), ips);
    }

    pub fn add_local_ip(&mut self, ip: IpAddr) {
        self.local_ips.push(ip);
    }
}

impl HostResolver for MapHostResolver {
    fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let lower = host.to_ascii_lowercase();
        self.hosts
            .get(&lower)
            .cloned()
            .ok_or_else(|| "unknown host".to_owned())
    }

    fn is_this_computer(&self, ip: IpAddr) -> bool {
        self.local_ips.contains(&ip) || is_tailscale_service_ip(ip)
    }
}

/// Default system host resolver (uses `std::net::ToSocketAddrs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemHostResolver;

impl HostResolver for SystemHostResolver {
    fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        use std::net::ToSocketAddrs as _;
        let addrs = (host, 443).to_socket_addrs().map_err(|e| e.to_string())?;
        let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
        if ips.is_empty() {
            Err("no addresses resolved".to_owned())
        } else {
            Ok(ips)
        }
    }

    fn is_this_computer(&self, ip: IpAddr) -> bool {
        is_tailscale_service_ip(ip) || std::net::UdpSocket::bind((ip, 0)).is_ok()
    }
}

/// Validate that a callback URL is reachable by a Tailscale/remote peer (SSRF guard).
///
/// Rejects loopback, private RFC1918, link-local, local domains (`.local`, `.lan`, `.home.arpa`,
/// `.localhost`), Tailscale service addresses (`100.100.100.100`, `fd7a:115c:a1e0::53`), and
/// hostnames resolving to any of those.
pub fn check_peer_ssrf(url: &str, resolver: &dyn HostResolver) -> Result<IpAddr, McpEventsError> {
    let parsed = Url::parse(url)
        .map_err(|_| McpEventsError::new(ERR_INVALID_PARAMS, "Invalid callback URL.", None))?;
    let host = parsed.host_str().ok_or_else(|| {
        McpEventsError::new(ERR_INVALID_PARAMS, "Callback URL has no host.", None)
    })?;
    let clean_host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();

    if host_is_private(clean_host.trim_end_matches('.'))
        && !clean_host.parse().is_ok_and(is_tailscale_peer_ip)
    {
        return Err(McpEventsError::new(
            ERR_FORBIDDEN,
            "Callback URL cannot target this computer or its local network.",
            None,
        ));
    }

    let ips = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        resolver
            .resolve(&clean_host)
            .map_err(|_| McpEventsError::callback_failed("challenge_failed"))?
    };

    if ips.is_empty() {
        return Err(McpEventsError::callback_failed("challenge_failed"));
    }

    for &address in &ips {
        let ip = address.to_canonical();
        if resolver.is_this_computer(ip) || is_tailscale_service_ip(ip) {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Callback URL cannot target this computer or its local network.",
                None,
            ));
        }
        // Tailscale peer IPs (100.64.0.0/10 minus 100.100.100.100 and 100.64.0.x) are allowed;
        // other non-public IPs (loopback, RFC1918, link-local, ULA, multicast, broadcast) are blocked.
        let non_global_v4 =
            matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 0 || v4.is_documentation());
        if non_global_v4 || (!is_tailscale_peer_ip(ip) && ip_is_private_or_local(ip)) {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Callback URL cannot target this computer or its local network.",
                None,
            ));
        }
    }

    Ok(ips[0])
}

type Subscriptions = HashMap<String, McpEventSubscription>;
type DeliveryGate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

fn remove_expired(subs: &mut Subscriptions, now: i64) -> Vec<String> {
    let mut expired = Vec::new();
    subs.retain(|id, sub| {
        if sub.refresh_before_unix <= now {
            expired.push(id.clone());
            return false;
        }
        true
    });
    expired
}

fn credential_error() -> McpEventsError {
    McpEventsError::new(
        -32603,
        "RustyWhisper could not save the subscription's secret. Unlock the system credential store, then retry.",
        None,
    )
}

fn storage_error() -> McpEventsError {
    McpEventsError::new(
        -32603,
        "RustyWhisper could not save the subscription.",
        None,
    )
}

fn iso_timestamp(timestamp: i64) -> String {
    Utc.timestamp_opt(timestamp, 0)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn write_subscriptions(path: &Path, subscriptions: &Subscriptions) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let now = Utc::now().timestamp();
    let mut records: Vec<_> = subscriptions
        .values()
        .filter(|s| s.refresh_before_unix > now)
        .collect();
    records.sort_unstable_by_key(|s| &s.id);
    let records: Vec<_> = records
        .into_iter()
        .map(McpEventSubscription::to_record)
        .collect();
    let mut file = tempfile::Builder::new()
        .prefix(".mcp-event-subscriptions.")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    serde_json::to_writer_pretty(&mut file, &json!({"version": 1, "subscriptions": records}))?;
    file.write_all(b"\n")?;
    file.flush()?;
    file.as_file().sync_all()?;
    let mut attempts = if cfg!(windows) { 20 } else { 1 };
    loop {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(err) if attempts > 1 && err.error.kind() == io::ErrorKind::PermissionDenied => {
                file = err.file;
                attempts -= 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(err.error),
        }
    }
}

/// Manager for MCP Events (`events/list`, `events/subscribe`, `events/unsubscribe`) and delivery.
pub struct McpEventsManager {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<dyn SecretStore>,
    resolver: Arc<dyn HostResolver>,
    principal: String,
    max_subscriptions: usize,
    retry_delays: Vec<Duration>,
    subscriptions: Mutex<Subscriptions>,
    profile: Option<PathBuf>,
    // Serialize credential and file mutations. Readers of the active
    // subscription list never wait for either slow store.
    writes: Mutex<()>,
    cleared: watch::Sender<()>,
    delivery_gate: Option<DeliveryGate>,
    verified_urls: Mutex<HashMap<String, Instant>>,
}

impl McpEventsManager {
    #[must_use]
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        secrets: Arc<dyn SecretStore>,
        resolver: Arc<dyn HostResolver>,
    ) -> Self {
        Self {
            transport,
            secrets,
            resolver,
            principal: MCP_EVENTS_PRINCIPAL.to_owned(),
            max_subscriptions: MAX_SUBSCRIPTIONS,
            retry_delays: vec![
                Duration::from_secs(2),
                Duration::from_secs(10),
                Duration::from_secs(60),
            ],
            subscriptions: Mutex::new(HashMap::new()),
            profile: None,
            writes: Mutex::new(()),
            cleared: watch::channel(()).0,
            delivery_gate: None,
            verified_urls: Mutex::new(HashMap::new()),
        }
    }

    /// Attach the profile's optional subscription store before serving requests.
    #[must_use]
    pub fn with_profile(mut self, path: PathBuf) -> Self {
        self.profile = Some(path.clone());
        if let Err(err) = self.load_from_file(&path) {
            tracing::warn!(kind = ?err.kind(), "Could not load MCP event subscriptions");
        }
        self
    }

    fn secret_name(&self, id: &str) -> String {
        match &self.profile {
            Some(path) => profile_event_secret_name(path, id),
            None => mcp_event_secret_name(id),
        }
    }

    /// Recheck the current listener and permissions for this origin at
    /// delivery time, including after each retry delay.
    #[must_use]
    pub fn with_delivery_gate(mut self, gate: DeliveryGate) -> Self {
        self.delivery_gate = Some(gate);
        self
    }

    #[must_use]
    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = delays;
        self
    }

    #[must_use]
    pub fn with_max_subscriptions(mut self, max: usize) -> Self {
        self.max_subscriptions = max;
        self
    }

    /// Returns `true` when MCP Events is enabled and live events are allowed in `settings`.
    #[must_use]
    pub fn is_active(&self, settings: &AppSettings) -> bool {
        settings.automation.mcp_events_enabled && settings.automation.api_live_events
    }

    fn check_switches(&self, settings: &AppSettings) -> Result<(), McpEventsError> {
        if !settings.automation.mcp_events_enabled {
            return Err(McpEventsError::new(ERR_FORBIDDEN, OFF_MESSAGE, None));
        }
        if !settings.automation.api_live_events {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Allow live events in RustyWhisper Settings > API & MCP.",
                None,
            ));
        }
        Ok(())
    }

    /// Handle `events/list`.
    pub fn list_events(&self, settings: &AppSettings) -> Result<Value, McpEventsError> {
        self.check_switches(settings)?;
        let events: Vec<Value> = PUBLIC_EVENT_CATALOG
            .iter()
            .map(|(name, desc)| {
                json!({
                    "name": name,
                    "description": desc,
                    "delivery": ["webhook"],
                    "inputSchema": event_input_schema(name),
                    "payloadSchema": { "type": "object" },
                })
            })
            .collect();
        Ok(json!({ "events": events }))
    }

    /// Handle `events/subscribe` with full validation order, SSRF guard, and challenge verification.
    pub async fn subscribe(
        &self,
        params: &Value,
        settings: &AppSettings,
        origin: &str,
    ) -> Result<Value, McpEventsError> {
        self.check_switches(settings)?;

        let obj = params.as_object().ok_or_else(|| {
            McpEventsError::new(ERR_INVALID_PARAMS, "params must be an object.", None)
        })?;

        // 1. Event name
        let name = obj.get("name").and_then(Value::as_str).ok_or_else(|| {
            McpEventsError::new(ERR_INVALID_PARAMS, "name must be a string.", None)
        })?;
        if !is_public_event_type(name) {
            return Err(McpEventsError::new(
                ERR_NOT_FOUND,
                format!("Unknown event type: {name}"),
                None,
            ));
        }

        // 2. Arguments
        let arguments = normalize_event_arguments(name, obj.get("arguments"))?;

        // 3. Delivery object
        let (url, secret) = parse_delivery(obj.get("delivery"), true)?;

        // 4. Peer SSRF guard (checked after secret, before lifetime)
        let is_peer = origin != ORIGIN_LOCAL;
        let checked_ip = is_peer
            .then(|| check_peer_ssrf(&url, self.resolver.as_ref()))
            .transpose()?;

        // 5. Lifetime (`ttlMs`)
        let ttl_ms = parse_ttl_ms(obj.get("ttlMs"))?;

        let sub_id = subscription_id(&self.principal, &url, name, &arguments);

        // Check before the challenge, then again under the writer lock:
        // concurrent challenges may compete for the final slot.
        let cleared = self.cleared.subscribe();
        self.check_capacity(&sub_id)?;
        let already_verified = {
            let mut cache = self.verified_urls.lock().expect("verified cache lock");
            let now = Instant::now();
            cache.retain(|_, exp| *exp > now);
            cache.contains_key(&url)
        };
        if !already_verified {
            self.verify_callback(&sub_id, &url, &secret, checked_ip)
                .await?;
        }

        let active = settings.automation.mcp_enabled
            && (!is_peer || settings.automation.mcp_tailscale_enabled)
            && self.delivery_gate.as_ref().is_none_or(|gate| gate(origin));
        let _write = self.writes.lock().expect("mcp events write lock");
        if cleared.has_changed().unwrap_or(true) {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Subscriptions were cleared.",
                None,
            ));
        }
        self.check_capacity(&sub_id)?;
        let now = Utc::now().timestamp();
        let refresh_before_unix = now + ttl_ms / 1000;
        let mut next = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .clone();
        let expired = remove_expired(&mut next, now);
        let existing = next.remove(&sub_id);
        let refresh = existing.is_some();
        let mut sub = existing.unwrap_or_else(|| McpEventSubscription {
            id: sub_id.clone(),
            name: name.to_owned(),
            url: url.clone(),
            arguments,
            origin: origin.to_owned(),
            refresh_before_unix,
            created_at: iso_timestamp(now),
            last_error: None,
            last_delivery_at: None,
            failed_since: None,
            generation: Uuid::new_v4(),
            previous_secret: None,
            previous_secret_until: None,
        });
        if sub.origin != origin {
            // A change in scope cannot inherit jobs queued under the prior scope.
            sub.generation = Uuid::new_v4();
        }
        sub.origin = origin.to_owned();
        sub.refresh_before_unix = refresh_before_unix;
        let key = self.secret_name(&sub_id);
        let current = self
            .secrets
            .get_secret(&key)
            .map_err(|_| credential_error())?;
        let changed = current.as_deref() != Some(&secret);
        if changed {
            self.secrets
                .set_secret(&key, &secret)
                .map_err(|_| credential_error())?;
            if refresh && current.is_some() {
                sub.previous_secret.clone_from(&current);
                sub.previous_secret_until =
                    Some(Instant::now() + Duration::from_secs_f64(ROTATION_WINDOW_SECS));
            }
        }
        let mut status = json!({"active": active});
        for (field, value) in [
            ("lastDeliveryAt", &sub.last_delivery_at),
            ("lastError", &sub.last_error),
            ("failedSince", &sub.failed_since),
        ] {
            if let Some(value) = value {
                status[field] = json!(value);
            }
        }
        next.insert(sub_id.clone(), sub);
        if self.save_profile(&next).is_err() {
            if changed {
                match current {
                    Some(previous) => self.secrets.set_secret(&key, &previous),
                    None => self.secrets.delete_secret(&key),
                }
                .map_err(|_| credential_error())?;
            }
            return Err(storage_error());
        }
        *self.subscriptions.lock().expect("mcp events subs lock") = next;
        for id in expired {
            if id != sub_id {
                self.delete_secret(&id);
            }
        }
        if !already_verified {
            self.verified_urls
                .lock()
                .expect("verified cache lock")
                .insert(
                    url,
                    Instant::now() + Duration::from_secs_f64(VERIFY_CACHE_SECS),
                );
        }
        Ok(json!({
            "id": sub_id,
            "refreshBefore": iso_timestamp(refresh_before_unix),
            "cursor": Value::Null,
            "truncated": false,
            "deliveryStatus": status,
        }))
    }

    fn check_capacity(&self, id: &str) -> Result<(), McpEventsError> {
        let now = Utc::now().timestamp();
        let subs = self.subscriptions.lock().expect("mcp events subs lock");
        if subs.get(id).is_none_or(|s| s.refresh_before_unix <= now)
            && subs
                .values()
                .filter(|s| s.refresh_before_unix > now)
                .count()
                >= self.max_subscriptions
        {
            return Err(McpEventsError::new(
                ERR_RESOURCE_EXHAUSTED,
                format!(
                    "At most {} event subscriptions are allowed.",
                    self.max_subscriptions
                ),
                Some(json!({"limit": "subscriptions", "max": self.max_subscriptions})),
            ));
        }
        Ok(())
    }

    /// Handle `events/unsubscribe` (idempotent `{}` whether or not the subscription existed).
    pub fn unsubscribe(
        &self,
        params: &Value,
        settings: &AppSettings,
    ) -> Result<Value, McpEventsError> {
        self.check_switches(settings)?;

        let obj = params.as_object().ok_or_else(|| {
            McpEventsError::new(ERR_INVALID_PARAMS, "params must be an object.", None)
        })?;
        let name = obj.get("name").and_then(Value::as_str).ok_or_else(|| {
            McpEventsError::new(ERR_INVALID_PARAMS, "name must be a string.", None)
        })?;
        if !is_public_event_type(name) {
            return Err(McpEventsError::new(
                ERR_NOT_FOUND,
                format!("Unknown event type: {name}"),
                None,
            ));
        }
        let arguments = normalize_event_arguments(name, obj.get("arguments"))?;
        let (url, _) = parse_delivery(obj.get("delivery"), false)?;
        let sub_id = subscription_id(&self.principal, &url, name, &arguments);

        let _write = self.writes.lock().expect("mcp events write lock");
        let mut next = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .clone();
        if next.remove(&sub_id).is_some() {
            self.save_profile(&next).map_err(|_| storage_error())?;
            *self.subscriptions.lock().expect("mcp events subs lock") = next;
            self.delete_secret(&sub_id);
        }

        Ok(json!({}))
    }

    /// Deliver `event` to all matching active subscriptions using Standard Webhooks signatures
    /// and `X-MCP-Subscription-Id`. Returns `(delivered_count, failed_count)`.
    pub async fn deliver_event(&self, event: &BusEvent, settings: &AppSettings) -> (usize, usize) {
        if !self.is_active(settings) || !settings.automation.mcp_enabled {
            return (0, 0);
        }

        let cleared = self.cleared.subscribe();
        self.prune_expired();
        let now = Utc::now().timestamp();
        let matching: Vec<_> = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .values()
            .filter(|s| {
                s.refresh_before_unix > now
                    && s.matches_event(event)
                    && (s.origin == ORIGIN_LOCAL || settings.automation.mcp_tailscale_enabled)
            })
            .cloned()
            .collect();
        let mut delivered = 0;
        let mut failed = 0;
        for sub in matching {
            if cleared.has_changed().unwrap_or(true) {
                break;
            }
            match self.deliver_one(&sub, event, cleared.clone()).await {
                Some(true) => delivered += 1,
                Some(false) => failed += 1,
                None => {}
            }
        }
        (delivered, failed)
    }

    fn signing_keys(&self, sub: &McpEventSubscription) -> Option<(String, Option<String>)> {
        // Never observe an uncommitted key change or a key belonging to a
        // later subscription that happened to reuse this deterministic ID.
        let _write = self.writes.lock().expect("mcp events write lock");
        let previous = {
            let mut subscriptions = self.subscriptions.lock().expect("mcp events subs lock");
            let current = subscriptions.get_mut(&sub.id)?;
            if current.generation != sub.generation
                || current.refresh_before_unix <= Utc::now().timestamp()
            {
                return None;
            }
            if current
                .previous_secret_until
                .is_some_and(|deadline| deadline <= Instant::now())
            {
                current.previous_secret = None;
                current.previous_secret_until = None;
            }
            current.previous_secret.clone()
        };
        let secret = self
            .secrets
            .get_secret(&self.secret_name(&sub.id))
            .ok()
            .flatten()?;
        Some((secret, previous))
    }

    async fn deliver_one(
        &self,
        sub: &McpEventSubscription,
        event: &BusEvent,
        mut cleared: watch::Receiver<()>,
    ) -> Option<bool> {
        let envelope = json!({
            "eventId": event.id,
            "name": event.event_type,
            "timestamp": event.time,
            "data": event.data,
            "cursor": Value::Null,
        });
        let body = serde_json::to_vec(&envelope).ok()?;
        if body.len() > MAX_PAYLOAD_BYTES {
            self.record_delivery(sub, Some("payload_too_large".to_owned()));
            return Some(false);
        }
        let peer = sub.origin != ORIGIN_LOCAL;
        for idx in 0..=self.retry_delays.len() {
            if cleared.has_changed().unwrap_or(true)
                || self
                    .delivery_gate
                    .as_ref()
                    .is_some_and(|gate| !gate(&sub.origin))
            {
                return None;
            }
            let Some((secret, previous)) = self.signing_keys(sub) else {
                self.record_delivery(sub, Some("secret_missing".to_owned()));
                return Some(false);
            };
            let checked_ip = if peer {
                let Ok(ip) = check_peer_ssrf(&sub.url, self.resolver.as_ref()) else {
                    self.record_delivery(sub, Some("delivery_failed".to_owned()));
                    return Some(false);
                };
                Some(ip)
            } else {
                None
            };
            let Ok(mut headers) =
                signed_headers_with_rotation(&secret, previous.as_deref(), &event.id, &body, None)
            else {
                self.record_delivery(sub, Some("signing_failed".to_owned()));
                return Some(false);
            };
            headers.insert("Content-Type".to_owned(), CONTENT_TYPE_JSON.to_owned());
            headers.insert("X-MCP-Subscription-Id".to_owned(), sub.id.clone());

            let req = HttpRequest {
                method: "POST".to_owned(),
                url: sub.url.clone(),
                headers,
                body: body.clone(),
                timeout: Duration::from_secs_f64(REQUEST_TIMEOUT_SECS),
                follow_redirects: false,
                bypass_proxy: true,
                max_response_bytes: 0,
            };
            let response = tokio::select! {
                biased;
                _ = cleared.changed() => return None,
                result = async {
                    match checked_ip {
                        Some(ip) => self.transport.send_to_checked_ip(req, ip).await,
                        None => self.transport.send(req).await,
                    }
                } => result,
            };
            let (error, retryable, retry_after) = match response {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    self.record_delivery(sub, None);
                    return Some(true);
                }
                Ok(resp) => {
                    let retryable = matches!(resp.status, 408 | 425 | 429) || resp.status >= 500;
                    let delay = resp
                        .headers
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case("retry-after"))
                        .and_then(|(_, value)| parse_retry_after(value))
                        .unwrap_or_default()
                        .min(300.0);
                    let error = match resp.status {
                        413 => "payload_too_large",
                        0..400 => "redirect",
                        400..500 => "http_4xx",
                        _ => "http_5xx",
                    };
                    (error, retryable, Duration::from_secs_f64(delay))
                }
                Err(err) => ("delivery_failed", err.is_retryable(), Duration::ZERO),
            };
            self.record_delivery(
                sub,
                Some(if peer { "delivery_failed" } else { error }.into()),
            );
            let Some(delay) = self.retry_delays.get(idx).filter(|_| retryable) else {
                return Some(false);
            };
            tokio::select! {
                _ = cleared.changed() => return None,
                _ = tokio::time::sleep((*delay).max(retry_after)) => {}
            }
        }
        Some(false)
    }

    async fn verify_callback(
        &self,
        sub_id: &str,
        url: &str,
        secret: &str,
        checked_ip: Option<IpAddr>,
    ) -> Result<(), McpEventsError> {
        let is_peer = checked_ip.is_some();
        let challenge = Uuid::new_v4().simple().to_string();
        let msg_id = format!("ver_{}", &Uuid::new_v4().simple().to_string()[..20]);
        let body = serde_json::to_vec(&json!({
            "type": "verification",
            "challenge": challenge,
        }))
        .unwrap_or_default();
        let mut headers = signed_headers_with_rotation(secret, None, &msg_id, &body, None)
            .map_err(|_| {
                McpEventsError::new(ERR_INVALID_PARAMS, "Invalid signing secret.", None)
            })?;
        headers.insert("Content-Type".to_owned(), CONTENT_TYPE_JSON.to_owned());
        headers.insert("X-MCP-Subscription-Id".to_owned(), sub_id.to_owned());

        let req = HttpRequest {
            method: "POST".to_owned(),
            url: url.to_owned(),
            headers,
            body,
            timeout: Duration::from_secs_f64(REQUEST_TIMEOUT_SECS),
            follow_redirects: false,
            bypass_proxy: true,
            max_response_bytes: MAX_VERIFY_REPLY_BYTES,
        };

        let response = match checked_ip {
            Some(ip) => self.transport.send_to_checked_ip(req, ip),
            None => self.transport.send(req),
        };
        let resp = match response.await {
            Ok(r) => r,
            Err(err) => {
                let reason = if is_peer {
                    "challenge_failed"
                } else {
                    match err {
                        HttpTransportError::Timeout => "timeout",
                        HttpTransportError::ConnectError => "connection_refused",
                        HttpTransportError::TlsError => "tls_error",
                        _ => "challenge_failed",
                    }
                };
                return Err(McpEventsError::callback_failed(reason));
            }
        };

        if !(200..300).contains(&resp.status) {
            let reason = if is_peer {
                "challenge_failed"
            } else if resp.status >= 500 {
                "http_5xx"
            } else if resp.status >= 400 {
                "http_4xx"
            } else {
                "challenge_failed"
            };
            return Err(McpEventsError::callback_failed(reason));
        }

        let echoed = serde_json::from_slice::<Value>(&resp.body)
            .ok()
            .and_then(|v| {
                v.get("challenge")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        if echoed.as_deref() != Some(challenge.as_str()) {
            return Err(McpEventsError::callback_failed("challenge_failed"));
        }
        Ok(())
    }

    fn record_delivery(&self, sub: &McpEventSubscription, err: Option<String>) {
        let _write = self.writes.lock().expect("mcp events write lock");
        let mut subs = self.subscriptions.lock().expect("mcp events subs lock");
        let Some(current) = subs
            .get_mut(&sub.id)
            .filter(|s| s.generation == sub.generation)
        else {
            return;
        };
        let now = iso_timestamp(Utc::now().timestamp());
        if err.is_some() {
            current.failed_since.get_or_insert(now);
        } else {
            current.last_delivery_at = Some(now);
            current.failed_since = None;
        }
        current.last_error = err;
    }

    fn prune_expired(&self) {
        let now = Utc::now().timestamp();
        if !self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .values()
            .any(|s| s.refresh_before_unix <= now)
        {
            return;
        }
        let _write = self.writes.lock().expect("mcp events write lock");
        let mut next = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .clone();
        let expired = remove_expired(&mut next, now);
        if self.save_profile(&next).is_ok() {
            *self.subscriptions.lock().expect("mcp events subs lock") = next;
            for id in expired {
                self.delete_secret(&id);
            }
        }
    }

    /// Number of currently active (unexpired) subscriptions.
    #[must_use]
    pub fn subscription_count(&self) -> usize {
        let now = Utc::now().timestamp();
        self.subscriptions
            .lock()
            .expect("mcp events subs lock")
            .values()
            .filter(|s| s.refresh_before_unix > now)
            .count()
    }

    fn save_profile(&self, next: &Subscriptions) -> io::Result<()> {
        if let Some(path) = &self.profile {
            write_subscriptions(path, next)?;
        }
        Ok(())
    }

    fn delete_secret(&self, id: &str) {
        if self.secrets.delete_secret(&self.secret_name(id)).is_err() {
            tracing::warn!("Could not delete a retired MCP event secret");
        }
    }

    /// The file replacement commits before revocation so a failed write
    /// cannot silently resurrect deleted subscriptions at the next launch.
    pub fn try_clear_subscriptions(&self) -> io::Result<usize> {
        let _write = self.writes.lock().expect("mcp events write lock");
        self.save_profile(&Subscriptions::new())?;
        let removed =
            std::mem::take(&mut *self.subscriptions.lock().expect("mcp events subs lock"));
        self.cleared.send_replace(());
        self.verified_urls
            .lock()
            .expect("verified cache lock")
            .clear();
        let now = Utc::now().timestamp();
        for id in removed.keys() {
            self.delete_secret(id);
        }
        Ok(removed
            .values()
            .filter(|s| s.refresh_before_unix > now)
            .count())
    }

    pub fn clear_subscriptions(&self) -> usize {
        self.try_clear_subscriptions().unwrap_or_else(|err| {
            tracing::warn!(kind = ?err.kind(), "Could not clear MCP event subscriptions");
            0
        })
    }

    /// Export active metadata in the Python profile's version 1 format.
    pub fn save_to_file(&self, path: &Path) -> io::Result<()> {
        let _write = self.writes.lock().expect("mcp events write lock");
        let current = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .clone();
        write_subscriptions(path, &current)
    }

    /// Import validated Python records and earlier Rust array exports.
    pub fn load_from_file(&self, path: &Path) -> io::Result<usize> {
        let _write = self.writes.lock().expect("mcp events write lock");
        let file = match std::fs::File::open(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
            result => result?,
        };
        // One version-1 profile contains at most 50 small callback records.
        const MAX_PROFILE_BYTES: u64 = 8 * 1024 * 1024;
        let mut raw = Vec::new();
        file.take(MAX_PROFILE_BYTES + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 > MAX_PROFILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Oversized subscription profile",
            ));
        }
        let payload: Value = serde_json::from_slice(&raw)?;
        let legacy = payload.is_array();
        let records = if legacy {
            payload.as_array()
        } else if payload.get("version").and_then(Value::as_u64) == Some(1) {
            payload.get("subscriptions").and_then(Value::as_array)
        } else {
            None
        }
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Invalid subscription profile")
        })?;
        let now = Utc::now().timestamp();
        let mut next = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .clone();
        let mut loaded = 0;
        let mut expired = Vec::new();
        for record in records {
            let Some(sub) = McpEventSubscription::from_record(record, &self.principal, legacy)
            else {
                continue;
            };
            if sub.refresh_before_unix <= now {
                expired.push(sub.id);
            } else if sub.refresh_before_unix <= now + MAX_TTL_MS / 1000
                && next.len() < self.max_subscriptions
                && !next.contains_key(&sub.id)
            {
                next.insert(sub.id.clone(), sub);
                loaded += 1;
            }
        }
        // Manual imports cannot revoke credentials. For a real profile
        // only discard the key after committing its expiry to disk.
        if self.profile.as_deref() == Some(path)
            && !expired.is_empty()
            && self.save_profile(&next).is_ok()
        {
            for id in expired {
                if !next.contains_key(&id) {
                    self.delete_secret(&id);
                }
            }
        }
        *self.subscriptions.lock().expect("mcp events subs lock") = next;
        Ok(loaded)
    }
}

fn event_input_schema(name: &str) -> Value {
    match name {
        "recording.started" | "transcription.completed" => json!({
            "type": "object",
            "properties": {
                "action_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "modes": {
                    "type": "array",
                    "items": { "type": "string", "enum": FILTER_MODES },
                    "minItems": 1,
                    "uniqueItems": true
                }
            },
            "additionalProperties": false
        }),
        "action.ran" | "channel.message" | "route.decided" => json!({
            "type": "object",
            "properties": {
                "action_id": { "type": "string", "minLength": 1, "maxLength": 200 }
            },
            "additionalProperties": false
        }),
        _ => json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
    }
}

/// Normalize and validate MCP Events filter arguments (`services/agent_mcp/events_ext.py`).
pub fn normalize_event_arguments(name: &str, raw: Option<&Value>) -> Result<Value, McpEventsError> {
    if !is_public_event_type(name) {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            format!("Unknown event name: {name}"),
            None,
        ));
    }
    let Some(val) = raw else {
        return Ok(json!({}));
    };
    if val.is_null() {
        return Ok(json!({}));
    }
    let obj = val.as_object().ok_or_else(|| {
        McpEventsError::new(ERR_INVALID_PARAMS, "arguments must be an object.", None)
    })?;

    let supports_action_id = matches!(
        name,
        "recording.started"
            | "transcription.completed"
            | "action.ran"
            | "channel.message"
            | "route.decided"
    );
    let supports_modes = matches!(name, "recording.started" | "transcription.completed");

    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        match k.as_str() {
            "action_id" if supports_action_id => {
                let s = v.as_str().ok_or_else(|| {
                    McpEventsError::new(
                        ERR_INVALID_PARAMS,
                        "action_id must be a non-empty string up to 200 characters.",
                        None,
                    )
                })?;
                if s.is_empty() || s.chars().count() > 200 {
                    return Err(McpEventsError::new(
                        ERR_INVALID_PARAMS,
                        "action_id must be a non-empty string up to 200 characters.",
                        None,
                    ));
                }
                out.insert("action_id".to_owned(), json!(s));
            }
            "modes" if supports_modes => {
                let arr = v.as_array().ok_or_else(|| {
                    McpEventsError::new(
                        ERR_INVALID_PARAMS,
                        "modes must be a non-empty list of unique valid modes.",
                        None,
                    )
                })?;
                if arr.is_empty() {
                    return Err(McpEventsError::new(
                        ERR_INVALID_PARAMS,
                        "modes must be a non-empty list of unique valid modes.",
                        None,
                    ));
                }
                let mut modes: Vec<String> = Vec::with_capacity(arr.len());
                for item in arr {
                    let m = item.as_str().ok_or_else(|| {
                        McpEventsError::new(
                            ERR_INVALID_PARAMS,
                            "modes must be a non-empty list of unique valid modes.",
                            None,
                        )
                    })?;
                    if !FILTER_MODES.contains(&m) || modes.iter().any(|existing| existing == m) {
                        return Err(McpEventsError::new(
                            ERR_INVALID_PARAMS,
                            "modes must be a non-empty list of unique valid modes.",
                            None,
                        ));
                    }
                    modes.push(m.to_owned());
                }
                modes.sort();
                out.insert("modes".to_owned(), json!(modes));
            }
            _ => {
                return Err(McpEventsError::new(
                    ERR_INVALID_PARAMS,
                    format!("Unknown filter argument: {k}"),
                    None,
                ));
            }
        }
    }

    Ok(Value::Object(out))
}

fn parse_delivery(
    raw: Option<&Value>,
    subscribing: bool,
) -> Result<(String, String), McpEventsError> {
    let obj = raw.and_then(Value::as_object).ok_or_else(|| {
        McpEventsError::new(ERR_INVALID_PARAMS, "delivery must be an object.", None)
    })?;
    let mode = obj.get("mode").and_then(Value::as_str).ok_or_else(|| {
        McpEventsError::new(ERR_UNSUPPORTED, "delivery.mode must be \"webhook\".", None)
    })?;
    if mode != "webhook" {
        return Err(McpEventsError::new(
            ERR_UNSUPPORTED,
            "Only webhook delivery is supported.",
            None,
        ));
    }

    let url_str = obj.get("url").and_then(Value::as_str).ok_or_else(|| {
        McpEventsError::new(ERR_INVALID_PARAMS, "delivery.url must be a string.", None)
    })?;
    if url_str.is_empty() {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "delivery.url must not be empty.",
            None,
        ));
    }

    if !subscribing {
        return Ok((url_str.to_owned(), String::new()));
    }

    let parsed = validate_url(url_str)
        .map_err(|e| McpEventsError::new(ERR_INVALID_PARAMS, e.to_string(), None))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "Callback URL must not include credentials.",
            None,
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    if parsed.scheme() == "http" && !is_loopback_host(host) {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "Callback URL must use https:// except for loopback addresses.",
            None,
        ));
    }

    let secret = obj.get("secret").and_then(Value::as_str).ok_or_else(|| {
        McpEventsError::new(
            ERR_INVALID_PARAMS,
            "delivery.secret must be a whsec_ string.",
            None,
        )
    })?;
    validate_secret_range(secret, SECRET_MIN_BYTES, SECRET_MAX_BYTES)
        .map_err(|e| McpEventsError::new(ERR_INVALID_PARAMS, e.to_string(), None))?;

    Ok((url_str.to_owned(), secret.to_owned()))
}

fn parse_ttl_ms(raw: Option<&Value>) -> Result<i64, McpEventsError> {
    let Some(val) = raw else {
        return Ok(DEFAULT_TTL_MS);
    };
    if val.is_null() {
        return Ok(MAX_TTL_MS);
    }
    if val.is_boolean() {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "ttlMs must be a positive number of milliseconds.",
            None,
        ));
    }
    let n = val.as_f64().ok_or_else(|| {
        McpEventsError::new(
            ERR_INVALID_PARAMS,
            "ttlMs must be a positive number of milliseconds.",
            None,
        )
    })?;
    if !n.is_finite() || n <= 0.0 {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "ttlMs must be a positive number of milliseconds.",
            None,
        ));
    }
    let clamped = if n >= MAX_TTL_MS as f64 {
        MAX_TTL_MS
    } else {
        (n as i64).clamp(MIN_TTL_MS, MAX_TTL_MS)
    };
    Ok(clamped)
}

/// Validate an MCP Events callback URL (`https://`, or `http://` on loopback only, no credentials).
pub fn validate_callback_url(url_str: &str) -> Result<String, McpEventsError> {
    let parsed = validate_url(url_str)
        .map_err(|e| McpEventsError::new(ERR_INVALID_PARAMS, e.to_string(), None))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "Callback URL must not include credentials.",
            None,
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    if parsed.scheme() == "http" && !is_loopback_host(host) {
        return Err(McpEventsError::new(
            ERR_INVALID_PARAMS,
            "Callback URL must use https:// except for loopback addresses.",
            None,
        ));
    }
    Ok(url_str.to_owned())
}

/// Validate and clamp a requested `ttlMs` value (`MIN_TTL_MS..=MAX_TTL_MS`).
pub fn parse_granted_ttl_ms(raw: Option<&Value>) -> Result<i64, McpEventsError> {
    parse_ttl_ms(raw)
}

/// Classify an HTTP status code returned by an MCP Events callback endpoint.
#[must_use]
pub fn status_category(status: u16) -> &'static str {
    match status {
        200..=299 => "ok",
        300..=399 => "redirect",
        408 | 425 | 429 | 500..=599 => "retryable",
        410 => "gone",
        400..=499 => "client_error",
        _ => "other",
    }
}

/// Parse strict UTC ISO-8601 `YYYY-MM-DDTHH:MM:SSZ` timestamps used in MCP Events records.
#[must_use]
pub fn parse_mcp_iso(value: &str) -> Option<i64> {
    if value.len() != 20 || !value.is_ascii() {
        return None;
    }
    let b = value.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || !(b[10] == b'T' || b[10] == b't')
        || b[13] != b':'
        || b[16] != b':'
        || !(b[19] == b'Z' || b[19] == b'z')
    {
        return None;
    }
    let normalized = value.to_ascii_uppercase();
    chrono::DateTime::parse_from_rfc3339(&normalized)
        .ok()
        .map(|dt| dt.timestamp())
}
