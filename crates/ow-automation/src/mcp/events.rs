//! MCP Events extension (`events/list`, `events/subscribe`, `events/unsubscribe`) with
//! signed callback challenge verification, SSRF guard, persistence, and signed webhook delivery
//! (`services/agent_mcp/events_ext.py`).

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, TimeZone, Utc};
use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::hooks::event_bus::{BusEvent, PUBLIC_EVENT_CATALOG, is_public_event_type};
use crate::hooks::models::{
    host_is_private, ip_is_private_or_local, is_loopback_host, is_tailscale_peer_ip,
    is_tailscale_service_ip, url_is_private, validate_url,
};
use crate::hooks::signing::{signed_headers_with_rotation, validate_secret_range};
use crate::hooks::webhooks::{
    CONTENT_TYPE_JSON, HttpRequest, HttpTransport, HttpTransportError, SecretStore,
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

pub const OFF_MESSAGE: &str = "MCP Events is turned off in OpenWhisper Settings > API & MCP.";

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
    pub last_error: Option<String>,
    #[serde(skip)]
    pub previous_secret: Option<String>,
    #[serde(skip)]
    pub previous_secret_until: Option<Instant>,
}

impl McpEventSubscription {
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
        is_tailscale_service_ip(ip)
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

    if host_is_private(&clean_host) {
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

    for &ip in &ips {
        if resolver.is_this_computer(ip) || is_tailscale_service_ip(ip) {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Callback URL cannot target this computer or its local network.",
                None,
            ));
        }
        // Tailscale peer IPs (100.64.0.0/10 minus 100.100.100.100 and 100.64.0.x) are allowed;
        // other non-public IPs (loopback, RFC1918, link-local, ULA, multicast, broadcast) are blocked.
        let is_shared_cgnat = match ip {
            IpAddr::V4(v4) => {
                let [a, b, c, _] = v4.octets();
                a == 100 && (64..=127).contains(&b) && (b == 64 && c == 0)
            }
            IpAddr::V6(_) => false,
        };
        if is_shared_cgnat || (!is_tailscale_peer_ip(ip) && ip_is_private_or_local(ip)) {
            return Err(McpEventsError::new(
                ERR_FORBIDDEN,
                "Callback URL cannot target this computer or its local network.",
                None,
            ));
        }
    }

    Ok(ips[0])
}

/// Manager for MCP Events (`events/list`, `events/subscribe`, `events/unsubscribe`) and delivery.
pub struct McpEventsManager {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<dyn SecretStore>,
    resolver: Arc<dyn HostResolver>,
    principal: String,
    max_subscriptions: usize,
    retry_delays: Vec<Duration>,
    subscriptions: Mutex<HashMap<String, McpEventSubscription>>,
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
            verified_urls: Mutex::new(HashMap::new()),
        }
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
                "Allow live events in OpenWhisper Settings > API & MCP.",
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
        if is_peer {
            check_peer_ssrf(&url, self.resolver.as_ref())?;
        }

        // 5. Lifetime (`ttlMs`)
        let ttl_ms = parse_ttl_ms(obj.get("ttlMs"))?;

        let sub_id = subscription_id(&self.principal, &url, name, &arguments);

        // 6. Cap check (only for new subscriptions; refreshes always allowed)
        let (is_refresh, old_secret) = {
            let mut guard = self.subscriptions.lock().expect("mcp events subs lock");
            let now_unix = Utc::now().timestamp();
            guard.retain(|_, s| s.refresh_before_unix > now_unix);
            let exists = guard.contains_key(&sub_id);
            if !exists && guard.len() >= self.max_subscriptions {
                return Err(McpEventsError::new(
                    ERR_RESOURCE_EXHAUSTED,
                    format!(
                        "At most {} event subscriptions are allowed.",
                        self.max_subscriptions
                    ),
                    None,
                ));
            }
            let prev = if exists {
                self.secrets
                    .get_secret(&mcp_event_secret_name(&sub_id))
                    .ok()
                    .flatten()
            } else {
                None
            };
            (exists, prev)
        };

        // 7. Signed callback challenge verification (cached for 1 hour per URL)
        let already_verified = {
            let mut cache = self.verified_urls.lock().expect("verified cache lock");
            let now = Instant::now();
            cache.retain(|_, exp| *exp > now);
            cache.contains_key(&url)
        };

        if !already_verified {
            self.verify_callback(&url, &secret, is_peer).await?;
            self.verified_urls
                .lock()
                .expect("verified cache lock")
                .insert(
                    url.clone(),
                    Instant::now() + Duration::from_secs_f64(VERIFY_CACHE_SECS),
                );
        }

        // Persist secret and subscription
        self.secrets
            .set_secret(&mcp_event_secret_name(&sub_id), &secret)
            .map_err(|e| McpEventsError::new(-32603, e.to_string(), None))?;

        let now_unix = Utc::now().timestamp();
        let refresh_before_unix = now_unix + (ttl_ms / 1000).max(1);
        let refresh_before_iso = Utc
            .timestamp_opt(refresh_before_unix, 0)
            .single()
            .unwrap_or_else(Utc::now)
            .to_rfc3339_opts(SecondsFormat::Secs, true);

        let (prev_secret, prev_until) =
            if is_refresh && old_secret.as_deref() != Some(secret.as_str()) {
                (
                    old_secret,
                    Some(Instant::now() + Duration::from_secs_f64(ROTATION_WINDOW_SECS)),
                )
            } else {
                (None, None)
            };

        let sub = McpEventSubscription {
            id: sub_id.clone(),
            name: name.to_owned(),
            url,
            arguments,
            origin: origin.to_owned(),
            refresh_before_unix,
            last_error: None,
            previous_secret: prev_secret,
            previous_secret_until: prev_until,
        };
        self.subscriptions
            .lock()
            .expect("mcp events subs lock")
            .insert(sub_id.clone(), sub);

        let active = settings.automation.mcp_enabled
            && settings.automation.mcp_events_enabled
            && settings.automation.api_live_events
            && (!is_peer || settings.automation.mcp_tailscale_enabled);

        Ok(json!({
            "id": sub_id,
            "refreshBefore": refresh_before_iso,
            "cursor": Value::Null,
            "truncated": false,
            "deliveryStatus": {
                "active": active,
                "lastError": Value::Null,
            },
        }))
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

        let removed = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .remove(&sub_id)
            .is_some();
        if removed {
            let _ = self.secrets.delete_secret(&mcp_event_secret_name(&sub_id));
        }

        Ok(json!({}))
    }

    /// Deliver `event` to all matching active subscriptions using Standard Webhooks signatures
    /// and `X-MCP-Subscription-Id`. Returns `(delivered_count, failed_count)`.
    pub async fn deliver_event(&self, event: &BusEvent, settings: &AppSettings) -> (usize, usize) {
        if !self.is_active(settings) || !settings.automation.mcp_enabled {
            return (0, 0);
        }

        let now_unix = Utc::now().timestamp();
        let matching: Vec<McpEventSubscription> = {
            let mut guard = self.subscriptions.lock().expect("mcp events subs lock");
            guard.retain(|_, s| s.refresh_before_unix > now_unix);
            guard
                .values()
                .filter(|s| {
                    s.matches_event(event)
                        && (s.origin == ORIGIN_LOCAL || settings.automation.mcp_tailscale_enabled)
                })
                .cloned()
                .collect()
        };

        let mut delivered = 0usize;
        let mut failed = 0usize;
        for sub in matching {
            if self.deliver_one(&sub, event).await {
                delivered += 1;
            } else {
                failed += 1;
            }
        }
        (delivered, failed)
    }

    async fn deliver_one(&self, sub: &McpEventSubscription, event: &BusEvent) -> bool {
        if sub.origin != ORIGIN_LOCAL && check_peer_ssrf(&sub.url, self.resolver.as_ref()).is_err()
        {
            self.set_last_error(&sub.id, Some("delivery_failed".to_owned()));
            return false;
        }
        let Ok(Some(secret)) = self.secrets.get_secret(&mcp_event_secret_name(&sub.id)) else {
            self.set_last_error(&sub.id, Some("missing_secret".to_owned()));
            return false;
        };

        let envelope = json!({
            "eventId": event.id,
            "name": event.event_type,
            "timestamp": event.time,
            "data": event.data,
            "cursor": Value::Null,
        });
        let Ok(body) = serde_json::to_vec(&envelope) else {
            return false;
        };
        if body.len() > MAX_PAYLOAD_BYTES {
            self.set_last_error(&sub.id, Some("payload_too_large".to_owned()));
            return false;
        }

        let prev_secret = sub.previous_secret.as_deref().filter(|_| {
            sub.previous_secret_until
                .is_some_and(|until| Instant::now() < until)
        });

        let max_attempts = self.retry_delays.len() + 1;
        for idx in 0..max_attempts {
            let Ok(mut headers) =
                signed_headers_with_rotation(&secret, prev_secret, &event.id, &body, None)
            else {
                self.set_last_error(&sub.id, Some("signing_failed".to_owned()));
                return false;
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
                bypass_proxy: url_is_private(&sub.url),
                max_response_bytes: 0,
            };

            match self.transport.send(req).await {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    self.set_last_error(&sub.id, None);
                    return true;
                }
                Ok(resp) => {
                    let retryable = matches!(resp.status, 408 | 425 | 429) || resp.status >= 500;
                    if !retryable || idx >= self.retry_delays.len() {
                        let err_str = if sub.origin != ORIGIN_LOCAL {
                            "delivery_failed".to_owned()
                        } else {
                            format!("http_{}", resp.status)
                        };
                        self.set_last_error(&sub.id, Some(err_str));
                        return false;
                    }
                }
                Err(_) => {
                    if idx >= self.retry_delays.len() {
                        self.set_last_error(&sub.id, Some("delivery_failed".to_owned()));
                        return false;
                    }
                }
            }
            let delay = self.retry_delays[idx];
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
        false
    }

    async fn verify_callback(
        &self,
        url: &str,
        secret: &str,
        is_peer: bool,
    ) -> Result<(), McpEventsError> {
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

        let req = HttpRequest {
            method: "POST".to_owned(),
            url: url.to_owned(),
            headers,
            body,
            timeout: Duration::from_secs_f64(REQUEST_TIMEOUT_SECS),
            follow_redirects: false,
            bypass_proxy: url_is_private(url),
            max_response_bytes: MAX_VERIFY_REPLY_BYTES,
        };

        let resp = match self.transport.send(req).await {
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

    fn set_last_error(&self, sub_id: &str, err: Option<String>) {
        if let Some(sub) = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .get_mut(sub_id)
        {
            sub.last_error = err;
        }
    }

    /// Number of currently active (unexpired) subscriptions.
    #[must_use]
    pub fn subscription_count(&self) -> usize {
        let mut guard = self.subscriptions.lock().expect("mcp events subs lock");
        let now = Utc::now().timestamp();
        guard.retain(|_, s| s.refresh_before_unix > now);
        guard.len()
    }

    /// Clear all subscriptions and delete their secrets.
    pub fn clear_subscriptions(&self) -> usize {
        let removed: Vec<String> = {
            let mut guard = self.subscriptions.lock().expect("mcp events subs lock");
            let ids: Vec<String> = guard.keys().cloned().collect();
            guard.clear();
            ids
        };
        for id in &removed {
            let _ = self.secrets.delete_secret(&mcp_event_secret_name(id));
        }
        self.verified_urls
            .lock()
            .expect("verified cache lock")
            .clear();
        removed.len()
    }

    /// Persist active subscriptions (without secrets) to a JSON file.
    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        let subs: Vec<McpEventSubscription> = self
            .subscriptions
            .lock()
            .expect("mcp events subs lock")
            .values()
            .cloned()
            .collect();
        let json_str = serde_json::to_string_pretty(&subs).unwrap_or_else(|_| "[]".to_owned());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, json_str)
    }

    /// Restore subscriptions from a JSON file (dropping expired entries).
    pub fn load_from_file(&self, path: &Path) -> std::io::Result<usize> {
        if !path.exists() {
            return Ok(0);
        }
        let raw = std::fs::read_to_string(path)?;
        let subs: Vec<McpEventSubscription> = serde_json::from_str(&raw).unwrap_or_default();
        let now = Utc::now().timestamp();
        let mut guard = self.subscriptions.lock().expect("mcp events subs lock");
        let mut loaded = 0usize;
        for sub in subs {
            if sub.refresh_before_unix > now {
                guard.insert(sub.id.clone(), sub);
                loaded += 1;
            }
        }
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
