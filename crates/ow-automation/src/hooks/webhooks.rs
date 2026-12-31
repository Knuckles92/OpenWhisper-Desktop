//! Signed webhook delivery with retries, injectable HTTP transport, and secret storage
//! (`services/automation/webhooks.py`).
//!
//! Never follows redirects; private/loopback URLs bypass system proxies; URLs, secrets,
//! and event payloads are never logged.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};
use crate::hooks::event_bus::{BusEvent, new_event_id, now_iso_ms};
use crate::hooks::models::{WebhookConfig, url_is_private, validate_url, webhook_secret_name};
use crate::hooks::signing::{new_secret, signed_headers};

/// Boxed `Send` future alias used by object-safe async traits across `ow-automation`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const WEBHOOK_TIMEOUT_SECS: f64 = 5.0;
pub const RETRY_DELAYS_SECS: &[f64] = &[1.0, 5.0, 25.0];
pub const RETRY_AFTER_MAX_SECS: f64 = 60.0;
pub const MAX_DELIVERY_RECORDS: usize = 50;
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
pub const WEBHOOK_TEST_EVENT_TYPE: &str = "webhook.test";
pub const CONTENT_TYPE_JSON: &str = "application/json";

/// OpenWhisper HTTP User-Agent string.
#[must_use]
pub fn user_agent() -> String {
    format!("OpenWhisper/{}", env!("CARGO_PKG_VERSION"))
}

/// Format timeout error copy matching OpenWhisper (`"No answer within 1.5 s"`).
#[must_use]
pub fn no_answer_copy(timeout_s: f64) -> String {
    let rounded = (timeout_s * 1000.0).round_ties_even() / 1000.0;
    let clean = if rounded == 0.0 { 0.0 } else { rounded };
    format!("No answer within {clean} s")
}

// ---------------------------------------------------------------------------
// Injectable SecretStore trait + InMemorySecretStore
// ---------------------------------------------------------------------------

/// Minimal credential storage port for webhook/action/MCP-event signing secrets.
pub trait SecretStore: Send + Sync {
    fn get_secret(&self, key: &str) -> AutomationResult<Option<String>>;
    fn set_secret(&self, key: &str, value: &str) -> AutomationResult<()>;
    fn delete_secret(&self, key: &str) -> AutomationResult<()>;
}

/// In-memory [`SecretStore`] suitable for tests and ephemeral sessions.
#[derive(Debug, Default, Clone)]
pub struct InMemorySecretStore {
    values: Arc<Mutex<HashMap<String, String>>>,
}

impl InMemorySecretStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for InMemorySecretStore {
    fn get_secret(&self, key: &str) -> AutomationResult<Option<String>> {
        let guard = self
            .values
            .lock()
            .map_err(|_| AutomationError::Internal("secret store lock poisoned".to_owned()))?;
        Ok(guard.get(key).cloned())
    }

    fn set_secret(&self, key: &str, value: &str) -> AutomationResult<()> {
        let mut guard = self
            .values
            .lock()
            .map_err(|_| AutomationError::Internal("secret store lock poisoned".to_owned()))?;
        guard.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete_secret(&self, key: &str) -> AutomationResult<()> {
        let mut guard = self
            .values
            .lock()
            .map_err(|_| AutomationError::Internal("secret store lock poisoned".to_owned()))?;
        guard.remove(key);
        Ok(())
    }
}

/// Ensure a saved webhook has a signing secret, generating and storing one on first use.
pub fn ensure_webhook_secret(store: &dyn SecretStore, hook_id: &str) -> AutomationResult<String> {
    let id = hook_id.trim();
    if id.is_empty() {
        return Err(AutomationError::validation("This webhook has no id."));
    }
    let key = webhook_secret_name(id);
    if let Some(existing) = store.get_secret(&key)?
        && !existing.is_empty()
    {
        return Ok(existing);
    }
    let fresh = new_secret();
    store.set_secret(&key, &fresh)?;
    Ok(fresh)
}

/// Rotate a webhook's signing secret, replacing any previous value.
pub fn rotate_webhook_secret(store: &dyn SecretStore, hook_id: &str) -> AutomationResult<String> {
    let id = hook_id.trim();
    if id.is_empty() {
        return Err(AutomationError::validation("This webhook has no id."));
    }
    let fresh = new_secret();
    store.set_secret(&webhook_secret_name(id), &fresh)?;
    Ok(fresh)
}

// ---------------------------------------------------------------------------
// Injectable HttpTransport trait + ReqwestHttpTransport + MockHttpTransport
// ---------------------------------------------------------------------------

/// Outbound HTTP request passed to [`HttpTransport`].
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub bypass_proxy: bool,
    pub max_response_bytes: usize,
}

/// Outbound HTTP response returned by [`HttpTransport`].
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// Sanitized transport-level error categories (never carry raw URLs or payloads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpTransportError {
    Timeout,
    ConnectError,
    TlsError,
    ProxyError,
    ResponseTooLarge,
    InvalidUrl,
    ConnectionClosed,
    Other(String),
}

impl HttpTransportError {
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::ConnectError
                | Self::TlsError
                | Self::ProxyError
                | Self::ConnectionClosed
        )
    }

    #[must_use]
    pub fn user_copy(&self, timeout_s: f64) -> String {
        match self {
            Self::Timeout => no_answer_copy(timeout_s),
            Self::ConnectError => "Couldn't connect".to_owned(),
            Self::TlsError => "TLS connection failed".to_owned(),
            Self::ProxyError => "The proxy refused the request".to_owned(),
            Self::ResponseTooLarge => "The reply was too large".to_owned(),
            Self::InvalidUrl => "The address can't be used".to_owned(),
            Self::ConnectionClosed => "The server closed the connection".to_owned(),
            Self::Other(kind) => format!("The request failed ({kind})"),
        }
    }
}

/// Object-safe outbound HTTP transport for webhooks, text filters, and MCP Events.
pub trait HttpTransport: Send + Sync {
    fn send(&self, request: HttpRequest)
    -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>>;

    /// Connect only to the address approved by the peer callback policy.
    /// Unsupported transports must not silently resolve the name again.
    fn send_to_checked_ip(
        &self,
        _request: HttpRequest,
        _ip: IpAddr,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        Box::pin(async { Err(HttpTransportError::InvalidUrl) })
    }
}

/// Production [`HttpTransport`] backed by `reqwest` with no redirects and private-host proxy bypass.
#[derive(Debug, Clone)]
pub struct ReqwestHttpTransport {
    public_client: reqwest::Client,
    private_client: reqwest::Client,
}

impl Default for ReqwestHttpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestHttpTransport {
    #[must_use]
    pub fn new() -> Self {
        let ua = user_agent();
        let public_client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(&ua)
            .build()
            .expect("build public reqwest client");
        let private_client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(&ua)
            .build()
            .expect("build private reqwest client");
        Self {
            public_client,
            private_client,
        }
    }
}

impl HttpTransport for ReqwestHttpTransport {
    fn send(
        &self,
        request: HttpRequest,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        let client = if request.bypass_proxy {
            self.private_client.clone()
        } else {
            self.public_client.clone()
        };
        Self::send_via(client, request)
    }

    fn send_to_checked_ip(
        &self,
        request: HttpRequest,
        ip: IpAddr,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        Box::pin(async move {
            let url = url::Url::parse(&request.url).map_err(|_| HttpTransportError::InvalidUrl)?;
            let host = url.host().ok_or(HttpTransportError::InvalidUrl)?;
            let port = url
                .port_or_known_default()
                .ok_or(HttpTransportError::InvalidUrl)?;
            // A dedicated client prevents reusing a pooled connection to a
            // different address. Keep the original URL for Host and TLS SNI.
            let mut builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .user_agent(user_agent());
            match host {
                url::Host::Domain(domain) => {
                    builder = builder.resolve(domain, SocketAddr::new(ip, port));
                }
                url::Host::Ipv4(v4) if IpAddr::V4(v4) == ip => {}
                url::Host::Ipv6(v6) if IpAddr::V6(v6) == ip => {}
                _ => return Err(HttpTransportError::InvalidUrl),
            }
            let client = builder
                .build()
                .map_err(|_| HttpTransportError::ConnectError)?;
            Self::send_via(client, request).await
        })
    }
}

impl ReqwestHttpTransport {
    fn send_via(
        client: reqwest::Client,
        request: HttpRequest,
    ) -> BoxFuture<'static, Result<HttpResponse, HttpTransportError>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes())
                .map_err(|_| HttpTransportError::InvalidUrl)?;
            let mut builder = client
                .request(method, &request.url)
                .timeout(request.timeout)
                .body(request.body);
            for (k, v) in &request.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            let mut resp = builder.send().await.map_err(|err| {
                if err.is_timeout() {
                    HttpTransportError::Timeout
                } else if err.is_connect() {
                    HttpTransportError::ConnectError
                } else if err.is_builder() {
                    HttpTransportError::InvalidUrl
                } else {
                    HttpTransportError::Other("TransportError".to_owned())
                }
            })?;

            let status = resp.status().as_u16();
            let mut headers = BTreeMap::new();
            for (k, v) in resp.headers() {
                if let Ok(val) = v.to_str() {
                    headers.insert(k.as_str().to_ascii_lowercase(), val.to_owned());
                }
            }

            let mut body = Vec::new();
            if request.max_response_bytes > 0 {
                while let Some(chunk) = resp.chunk().await.map_err(|err| {
                    if err.is_timeout() {
                        HttpTransportError::Timeout
                    } else {
                        HttpTransportError::ConnectionClosed
                    }
                })? {
                    if body.len().saturating_add(chunk.len()) > request.max_response_bytes {
                        return Err(HttpTransportError::ResponseTooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
            }

            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
    }
}

type HttpMockHandler =
    Arc<dyn Fn(&HttpRequest) -> Result<HttpResponse, HttpTransportError> + Send + Sync>;

/// Scripted in-memory [`HttpTransport`] for deterministic unit tests without network I/O.
#[derive(Clone, Default)]
pub struct MockHttpTransport {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    responses: Arc<Mutex<VecDeque<Result<HttpResponse, HttpTransportError>>>>,
    handler: Arc<Mutex<Option<HttpMockHandler>>>,
}

impl std::fmt::Debug for MockHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockHttpTransport")
            .field(
                "recorded_requests",
                &self.requests.lock().map(|r| r.len()).ok(),
            )
            .finish()
    }
}

impl MockHttpTransport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a scripted response to be returned on the next call.
    pub fn push_response(&self, resp: Result<HttpResponse, HttpTransportError>) {
        self.responses
            .lock()
            .expect("mock responses lock")
            .push_back(resp);
    }

    /// Enqueue a simple HTTP status + UTF-8 body response.
    pub fn push_status(&self, status: u16, body: impl Into<Vec<u8>>) {
        self.push_response(Ok(HttpResponse {
            status,
            headers: BTreeMap::new(),
            body: body.into(),
        }));
    }

    /// Install a dynamic responder callback used whenever the scripted queue is empty.
    pub fn set_handler<F>(&self, handler: F)
    where
        F: Fn(&HttpRequest) -> Result<HttpResponse, HttpTransportError> + Send + Sync + 'static,
    {
        *self.handler.lock().expect("mock handler lock") = Some(Arc::new(handler));
    }

    /// Snapshot of all captured outbound requests.
    #[must_use]
    pub fn captured_requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("mock requests lock").clone()
    }

    /// Clear recorded requests.
    pub fn clear_requests(&self) {
        self.requests.lock().expect("mock requests lock").clear();
    }
}

impl HttpTransport for MockHttpTransport {
    fn send_to_checked_ip(
        &self,
        request: HttpRequest,
        _ip: IpAddr,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        self.send(request)
    }

    fn send(
        &self,
        request: HttpRequest,
    ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
        self.requests
            .lock()
            .expect("mock requests lock")
            .push(request.clone());
        let queued = self
            .responses
            .lock()
            .expect("mock responses lock")
            .pop_front();
        let result = if let Some(r) = queued {
            r
        } else if let Some(cb) = self.handler.lock().expect("mock handler lock").clone() {
            cb(&request)
        } else {
            Ok(HttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: b"{}".to_vec(),
            })
        };
        Box::pin(async move { result })
    }
}

// ---------------------------------------------------------------------------
// Delivery records, one-off signed POSTs, and retryable WebhookDispatcher
// ---------------------------------------------------------------------------

/// Record of a single webhook delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub event_id: String,
    pub event_type: String,
    pub at: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub elapsed_ms: u64,
    pub error: String,
    pub attempt: u32,
}

/// Parse HTTP `Retry-After` header (delta seconds or RFC 2822/IMF-fixdate HTTP-date) relative to
/// `now`. Rejects negative/NaN/infinite numbers, invalid calendar dates, and trailing garbage.
#[must_use]
pub fn parse_retry_after_at(value: &str, now: DateTime<Utc>) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strict non-negative integer delta-seconds (RFC 9110: 1*DIGIT).
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(seconds) = trimmed.parse::<u64>() {
            return Some(seconds as f64);
        }
        return None;
    }
    // Reject signed/float/underscore/hex tokens as numeric Retry-After.
    if trimmed.parse::<f64>().is_ok() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        let delta = (dt.with_timezone(&Utc) - now).num_milliseconds() as f64 / 1000.0;
        return Some(delta.max(0.0));
    }
    None
}

/// Parse HTTP `Retry-After` header (delta seconds or RFC 2822 HTTP-date) relative to [`Utc::now`].
#[must_use]
pub fn parse_retry_after(value: &str) -> Option<f64> {
    parse_retry_after_at(value, Utc::now())
}

struct ExchangeOutcome {
    ok: bool,
    status: Option<u16>,
    elapsed_ms: u64,
    error: String,
    retryable: bool,
    retry_after: Option<f64>,
    body: Vec<u8>,
}

async fn exchange(
    transport: &dyn HttpTransport,
    url: &str,
    body: Vec<u8>,
    headers: BTreeMap<String, String>,
    timeout_s: f64,
    max_response_bytes: usize,
) -> ExchangeOutcome {
    let started = Instant::now();
    let req = HttpRequest {
        method: "POST".to_owned(),
        url: url.to_owned(),
        headers,
        body,
        timeout: Duration::from_secs_f64(timeout_s.max(0.05)),
        follow_redirects: false,
        bypass_proxy: url_is_private(url),
        max_response_bytes,
    };
    let resp = transport.send(req).await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match resp {
        Ok(res) => {
            if (200..300).contains(&res.status) {
                ExchangeOutcome {
                    ok: true,
                    status: Some(res.status),
                    elapsed_ms,
                    error: String::new(),
                    retryable: false,
                    retry_after: None,
                    body: res.body,
                }
            } else if (300..400).contains(&res.status) {
                ExchangeOutcome {
                    ok: false,
                    status: Some(res.status),
                    elapsed_ms,
                    error: format!("HTTP {}: redirects aren't followed", res.status),
                    retryable: false,
                    retry_after: None,
                    body: Vec::new(),
                }
            } else {
                let retryable = res.status == 408 || res.status == 429 || res.status >= 500;
                let retry_after = if retryable {
                    res.headers
                        .get("retry-after")
                        .and_then(|v| parse_retry_after(v))
                } else {
                    None
                };
                ExchangeOutcome {
                    ok: false,
                    status: Some(res.status),
                    elapsed_ms,
                    error: format!("HTTP {}", res.status),
                    retryable,
                    retry_after,
                    body: Vec::new(),
                }
            }
        }
        Err(err) => ExchangeOutcome {
            ok: false,
            status: None,
            elapsed_ms,
            error: err.user_copy(timeout_s),
            retryable: err.is_retryable(),
            retry_after: None,
            body: Vec::new(),
        },
    }
}

/// Execute a one-off Standard Webhooks signed JSON POST and optionally read up to `max_reply_bytes`.
#[allow(clippy::too_many_arguments)]
pub async fn post_signed_reply(
    transport: &dyn HttpTransport,
    url: &str,
    payload: &Value,
    secret: &str,
    timeout_s: f64,
    max_reply_bytes: usize,
    msg_id: Option<&str>,
    extra_headers: Option<&BTreeMap<String, String>>,
) -> (DeliveryRecord, Option<Vec<u8>>) {
    let at = now_iso_ms();
    let effective_id = msg_id
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            payload
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("msg_{}", &Uuid::new_v4().simple().to_string()[..24]));
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    if let Err(err) = validate_url(url) {
        return (
            DeliveryRecord {
                event_id: effective_id,
                event_type,
                at,
                ok: false,
                status: None,
                elapsed_ms: 0,
                error: err.to_string(),
                attempt: 1,
            },
            None,
        );
    }

    let Ok(body) = serde_json::to_vec(payload) else {
        return (
            DeliveryRecord {
                event_id: effective_id,
                event_type,
                at,
                ok: false,
                status: None,
                elapsed_ms: 0,
                error: "The message isn't valid JSON.".to_owned(),
                attempt: 1,
            },
            None,
        );
    };

    let sig_headers = match signed_headers(secret, &effective_id, &body, None) {
        Ok(h) => h,
        Err(err) => {
            return (
                DeliveryRecord {
                    event_id: effective_id,
                    event_type,
                    at,
                    ok: false,
                    status: None,
                    elapsed_ms: 0,
                    error: err.to_string(),
                    attempt: 1,
                },
                None,
            );
        }
    };

    let mut headers = BTreeMap::new();
    if let Some(extra) = extra_headers {
        for (k, v) in extra {
            let lower = k.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "content-type" | "webhook-id" | "webhook-timestamp" | "webhook-signature"
            ) {
                headers.insert(k.clone(), v.clone());
            }
        }
    }
    headers.insert("Content-Type".to_owned(), CONTENT_TYPE_JSON.to_owned());
    for (k, v) in sig_headers {
        headers.insert(k, v);
    }

    let effective_timeout = if timeout_s > 0.0 {
        timeout_s
    } else {
        WEBHOOK_TIMEOUT_SECS
    };
    let outcome = exchange(
        transport,
        url,
        body,
        headers,
        effective_timeout,
        max_reply_bytes,
    )
    .await;
    let record = DeliveryRecord {
        event_id: effective_id,
        event_type,
        at,
        ok: outcome.ok,
        status: outcome.status,
        elapsed_ms: outcome.elapsed_ms,
        error: outcome.error,
        attempt: 1,
    };
    let reply = if outcome.ok { Some(outcome.body) } else { None };
    (record, reply)
}

/// Execute a one-off signed JSON POST without reading a reply body.
pub async fn post_signed(
    transport: &dyn HttpTransport,
    url: &str,
    payload: &Value,
    secret: &str,
    timeout_s: f64,
    msg_id: Option<&str>,
    extra_headers: Option<&BTreeMap<String, String>>,
) -> DeliveryRecord {
    post_signed_reply(
        transport,
        url,
        payload,
        secret,
        timeout_s,
        0,
        msg_id,
        extra_headers,
    )
    .await
    .0
}

/// Retryable signed webhook delivery engine with bounded per-webhook delivery history.
pub struct WebhookDispatcher {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<dyn SecretStore>,
    retry_delays: Vec<Duration>,
    timeout_s: f64,
    records: Mutex<HashMap<String, VecDeque<DeliveryRecord>>>,
}

impl WebhookDispatcher {
    /// Construct a dispatcher with default OpenWhisper retry schedule `(1s, 5s, 25s)`.
    #[must_use]
    pub fn new(transport: Arc<dyn HttpTransport>, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            transport,
            secrets,
            retry_delays: RETRY_DELAYS_SECS
                .iter()
                .map(|&s| Duration::from_secs_f64(s))
                .collect(),
            timeout_s: WEBHOOK_TIMEOUT_SECS,
            records: Mutex::new(HashMap::new()),
        }
    }

    /// Override retry delays (useful in tests for zero-latency retry verification).
    #[must_use]
    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = delays;
        self
    }

    /// Override per-attempt timeout in seconds.
    #[must_use]
    pub fn with_timeout_s(mut self, timeout_s: f64) -> Self {
        self.timeout_s = timeout_s;
        self
    }

    /// Deliver `event` to `hook` with Standard Webhooks signing and exponential backoff retries.
    ///
    /// Returns the final [`DeliveryRecord`]; all attempts are recorded newest-first in [`Self::deliveries`].
    pub async fn deliver_event(&self, hook: &WebhookConfig, event: &BusEvent) -> DeliveryRecord {
        let secret = match ensure_webhook_secret(self.secrets.as_ref(), &hook.id) {
            Ok(s) => s,
            Err(err) => {
                let rec = DeliveryRecord {
                    event_id: event.id.clone(),
                    event_type: event.event_type.clone(),
                    at: now_iso_ms(),
                    ok: false,
                    status: None,
                    elapsed_ms: 0,
                    error: err.to_string(),
                    attempt: 1,
                };
                self.remember(&hook.id, rec.clone());
                return rec;
            }
        };

        let body = match event.to_wire_json() {
            Ok(s) => s.into_bytes(),
            Err(err) => {
                let rec = DeliveryRecord {
                    event_id: event.id.clone(),
                    event_type: event.event_type.clone(),
                    at: now_iso_ms(),
                    ok: false,
                    status: None,
                    elapsed_ms: 0,
                    error: err.to_string(),
                    attempt: 1,
                };
                self.remember(&hook.id, rec.clone());
                return rec;
            }
        };

        let max_attempts = self.retry_delays.len() + 1;
        let mut last_record = None;

        for idx in 0..max_attempts {
            let attempt = u32::try_from(idx + 1).unwrap_or(u32::MAX);
            let at = now_iso_ms();
            let mut headers = match signed_headers(&secret, &event.id, &body, None) {
                Ok(h) => h,
                Err(_) => {
                    let rec = DeliveryRecord {
                        event_id: event.id.clone(),
                        event_type: event.event_type.clone(),
                        at,
                        ok: false,
                        status: None,
                        elapsed_ms: 0,
                        error: "The signing secret is damaged. Make a new one in Settings."
                            .to_owned(),
                        attempt,
                    };
                    self.remember(&hook.id, rec.clone());
                    return rec;
                }
            };
            headers.insert("Content-Type".to_owned(), CONTENT_TYPE_JSON.to_owned());

            let outcome = exchange(
                self.transport.as_ref(),
                &hook.url,
                body.clone(),
                headers,
                self.timeout_s,
                0,
            )
            .await;

            let record = DeliveryRecord {
                event_id: event.id.clone(),
                event_type: event.event_type.clone(),
                at,
                ok: outcome.ok,
                status: outcome.status,
                elapsed_ms: outcome.elapsed_ms,
                error: outcome.error,
                attempt,
            };
            self.remember(&hook.id, record.clone());
            last_record = Some(record);

            if outcome.ok || !outcome.retryable || idx >= self.retry_delays.len() {
                break;
            }

            let mut delay = self.retry_delays[idx];
            if let Some(ra_s) = outcome.retry_after {
                let capped = Duration::from_secs_f64(ra_s.min(RETRY_AFTER_MAX_SECS));
                if capped > delay {
                    delay = capped;
                }
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }

        last_record.expect("at least one delivery attempt executed")
    }

    /// Send a synthetic `webhook.test` event (single attempt, never published to the bus).
    pub async fn send_test(&self, hook: &WebhookConfig) -> DeliveryRecord {
        let synthetic = BusEvent {
            id: new_event_id(),
            seq: 0,
            event_type: WEBHOOK_TEST_EVENT_TYPE.to_owned(),
            time: now_iso_ms(),
            v: crate::hooks::event_bus::EVENT_SCHEMA_VERSION,
            data: json!({
                "message": "This is a test delivery from RustyWhisper.",
                "webhook_id": hook.id,
            }),
            app_event: None,
            entry_ids: Vec::new(),
        };

        let secret = match ensure_webhook_secret(self.secrets.as_ref(), &hook.id) {
            Ok(s) => s,
            Err(err) => {
                let rec = DeliveryRecord {
                    event_id: synthetic.id,
                    event_type: synthetic.event_type,
                    at: now_iso_ms(),
                    ok: false,
                    status: None,
                    elapsed_ms: 0,
                    error: err.to_string(),
                    attempt: 1,
                };
                self.remember(&hook.id, rec.clone());
                return rec;
            }
        };

        let record = post_signed(
            self.transport.as_ref(),
            &hook.url,
            &synthetic.to_wire_value(),
            &secret,
            self.timeout_s,
            Some(&synthetic.id),
            None,
        )
        .await;
        self.remember(&hook.id, record.clone());
        record
    }

    /// Recent delivery attempts for `hook_id`, newest first.
    #[must_use]
    pub fn deliveries(&self, hook_id: &str) -> Vec<DeliveryRecord> {
        self.records
            .lock()
            .expect("webhook records lock")
            .get(hook_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn remember(&self, hook_id: &str, record: DeliveryRecord) {
        let mut guard = self.records.lock().expect("webhook records lock");
        let queue = guard
            .entry(hook_id.to_owned())
            .or_insert_with(|| VecDeque::with_capacity(MAX_DELIVERY_RECORDS));
        if queue.len() >= MAX_DELIVERY_RECORDS {
            queue.pop_back();
        }
        queue.push_front(record);
    }
}
