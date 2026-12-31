//! Remote Engine TLS WebSocket host server (`RemoteHostServer`).
//!
//! Serves `/openwhisper/v1/engine` over TLS 1.2+ with exact HTTP 404 body on wrong paths,
//! probe/pairing/hello/ready handshakes, PCM16 LE transcription via `ow_engine::SpeechBackend`,
//! FIFO work admission, recording/update holds, precision refusal (`a17-no-precision-control`),
//! staged record sync, direct history channel broker, and 15-minute read-only host MCP grants.

use crate::stream::HostStreams;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use ow_engine::backend::{ReadyState, SpeechBackend, TranscribeOptions};
use rand::RngCore;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::RemoteError;
use crate::ai_host::{self, HostAi};
use crate::controls::{Changes, HostSnapshot};
use crate::file_decode::FileDecodeService;
use crate::history::{HISTORY_QUERY_TIMEOUT, HistoryBroker, HistoryPeerOutbound};
use crate::mcp_session::PeerMcpSessionManager;
use crate::pairing::{
    APPROVAL_TIMEOUT, ApprovalDecision, ApprovalPairingManager, CodePairingManager,
    CodeVerifyOutcome, DeviceRegistry, PairedDevice,
};
use crate::records::HostRecordStore;
use crate::stats::{HostStatsSink, HostWork, count_words};
use crate::tailscale::Tailnet;
use crate::tls::{HostIdentity, ServerWsStream, accept_tls_ws};
use crate::wire::{
    CLOSE_BAD_REQUEST, CLOSE_BUSY, CLOSE_ENGINE_CHANGED, CLOSE_GOING_AWAY, CLOSE_NORMAL,
    CLOSE_TIMEOUT, CLOSE_UNAUTHORIZED, CODE_BAD_REQUEST, CODE_BUSY, CODE_ENGINE_CHANGED,
    CODE_ENGINE_RELOADING, CODE_FORBIDDEN, CODE_NOT_FOUND, CODE_PROTOCOL, CODE_UNAUTHORIZED,
    CODE_UNSUPPORTED, ENGINE_LOADING_MESSAGE, HANDSHAKE_TIMEOUT_S, HostModelInfo,
    KEEPALIVE_INTERVAL_S, PAIRING_NONCE_BYTES, PRECISION_REFUSAL, PROTOCOL_VERSION, SAMPLE_RATE,
    dumps_compact, dumps_default, header_phrases, hex_decode, hex_encode_lower,
    host_update_message, is_protocol_v1, payload_audio, unpack_frame,
};

/// Predicate deciding whether a sender IP address is allowed to initiate approval pairing.
pub type ApprovalSenderPredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Optional host-side callback controller for runtime configuration and model management
/// requests (`configure_runtime`, `select_model`, `model_catalog`, `download_model`,
/// `install_runtime`).
///
/// Installed via [`RemoteHostConfig::runtime_controller`] (defaults to `None`).
pub trait RemoteHostRuntimeController: Send + Sync {
    /// Read the ready models and runtime in one pass over installed files.
    fn snapshot(&self, _model: &str, _active: Option<&str>) -> Option<HostSnapshot> {
        None
    }

    /// Apply a validated device, language or style change to the current model.
    /// Note: `compute_type` precision requests are always refused with [`PRECISION_REFUSAL`]
    /// before this callback is invoked.
    fn configure_runtime(
        &self,
        family: &str,
        model: &str,
        changes: &Changes,
    ) -> Result<Value, RemoteError>;

    /// Switch the host's active speech model to `(family, model)` with optional `device`.
    fn select_model(
        &self,
        family: &str,
        model: &str,
        device: Option<&str>,
    ) -> Result<Value, RemoteError>;

    /// Return the host model catalog and transfer progress.
    fn list_models_catalog(&self) -> Result<Value, RemoteError>;

    /// Initiate or execute a model download for `(family, model)`.
    fn download_model(&self, family: &str, model: &str) -> Result<Value, RemoteError>;

    /// Initiate or execute a speech runtime installation for `(family, model, device)`.
    fn install_runtime(
        &self,
        family: &str,
        model: &str,
        device: &str,
    ) -> Result<Value, RemoteError>;
}

/// Shared by a desktop's local decoder and any server sharing that decoder.
/// A listener can start or restart while a model is still loading.
#[derive(Clone)]
pub struct HostEngineUpdates {
    loading: Arc<AtomicUsize>,
    changes: watch::Sender<()>,
}

impl Default for HostEngineUpdates {
    fn default() -> Self {
        Self {
            loading: Arc::default(),
            changes: watch::channel(()).0,
        }
    }
}

impl HostEngineUpdates {
    /// Keep speech unavailable across the entire switch, including rollback.
    pub fn begin_reload(&self) -> HostEngineReload {
        self.loading.fetch_add(1, Ordering::AcqRel);
        HostEngineReload(self.clone())
    }

    fn loading(&self) -> bool {
        self.loading.load(Ordering::Acquire) != 0
    }

    fn notify(&self) {
        if !self.loading() {
            self.changes.send_replace(());
        }
    }
}

#[must_use = "hold until the decoder has finished loading or rolling back"]
pub struct HostEngineReload(HostEngineUpdates);

impl Drop for HostEngineReload {
    fn drop(&mut self) {
        if self.0.loading.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.notify();
        }
    }
}

/// Configuration for [`RemoteHostServer`].
pub struct RemoteHostConfig {
    pub bind_addr: SocketAddr,
    pub product_name: String,
    pub host_name: String,
    pub identity: HostIdentity,
    pub addresses: Vec<String>,
    /// Resolve current addresses when an authenticated peer joins or pairs.
    pub address_source: Option<Arc<dyn Fn() -> Vec<String> + Send + Sync>>,
    pub handshake_timeout: Duration,
    pub keepalive_interval: Duration,
    pub max_handshakes: usize,
    pub max_connections: usize,
    pub max_active_jobs: usize,
    pub max_queued_jobs: usize,
    pub work_queue_timeout: Duration,
    pub allow_model_management: bool,
    pub keep_records: bool,
    pub engine_settled: bool,
    pub engine_updates: HostEngineUpdates,
    pub tailscale: Option<Arc<Tailnet>>,
    pub allow_tailscale_pairing: bool,
    pub available_models: Vec<HostModelInfo>,
    pub supported_devices: Vec<String>,
    pub supported_languages: Vec<String>,
    pub record_store: Option<Arc<HostRecordStore>>,
    pub file_decode: Option<Arc<FileDecodeService>>,
    pub mcp_session: Option<Arc<PeerMcpSessionManager>>,
    /// The paired computers, kept by the app between runs.
    pub registry: Arc<DeviceRegistry>,
    /// AI this computer does for paired ones. Each service has its own switch.
    pub ai: Option<Arc<HostAi>>,
    pub stats: Option<Arc<dyn HostStatsSink>>,
    pub runtime_controller: Option<Arc<dyn RemoteHostRuntimeController>>,
    pub approval_sender_check: Option<ApprovalSenderPredicate>,
    pub approval_timeout: Duration,
}

impl RemoteHostConfig {
    /// Creates a sensible host configuration for `bind_addr` and `identity`.
    #[must_use]
    pub fn new(
        bind_addr: SocketAddr,
        host_name: impl Into<String>,
        identity: HostIdentity,
    ) -> Self {
        Self {
            bind_addr,
            product_name: "OpenWhisper".to_owned(),
            host_name: host_name.into(),
            identity,
            addresses: Vec::new(),
            address_source: None,
            handshake_timeout: Duration::from_secs(HANDSHAKE_TIMEOUT_S),
            keepalive_interval: Duration::from_secs(KEEPALIVE_INTERVAL_S),
            max_handshakes: 12,
            max_connections: 32,
            max_active_jobs: 2,
            max_queued_jobs: 4,
            work_queue_timeout: Duration::from_secs(30),
            allow_model_management: false,
            keep_records: false,
            engine_settled: true,
            engine_updates: HostEngineUpdates::default(),
            tailscale: None,
            allow_tailscale_pairing: false,
            available_models: vec![HostModelInfo {
                family: "parakeet".to_owned(),
                model: "parakeet-v3".to_owned(),
                label: "Parakeet TDT 0.6B v3".to_owned(),
            }],
            supported_devices: vec!["auto".to_owned(), "cpu".to_owned(), "cuda".to_owned()],
            supported_languages: vec![
                "auto".to_owned(),
                "en".to_owned(),
                "es".to_owned(),
                "fr".to_owned(),
                "de".to_owned(),
            ],
            record_store: None,
            file_decode: None,
            mcp_session: None,
            registry: Arc::default(),
            ai: None,
            stats: None,
            runtime_controller: None,
            approval_sender_check: None,
            approval_timeout: APPROVAL_TIMEOUT,
        }
    }
}

/// Result of [`RemoteHostServer::update_status`].
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateHoldStatus {
    pub active: bool,
    pub expires_in_s: Option<f64>,
    pub active_recordings: usize,
    pub reconnecting_recording: bool,
    pub untracked_clients: usize,
    pub active_requests: usize,
    pub active_jobs: usize,
}

/// Live activity for the local host dashboard. Never sent to peers.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostSession {
    pub sharing_running: bool,
    pub engine_label: String,
    pub engine_device: String,
    pub uptime_seconds: u64,
    pub session_transcriptions: usize,
    pub session_errors: usize,
    pub busy_count: usize,
    pub connected: Vec<(String, String)>,
}

struct UpdateHold {
    token: String,
    expires_at: Arc<Instant>,
}

struct ConnectedClient {
    device_id: String,
    reports_recording: bool,
    recording_id: Option<String>,
}

// One lock makes checking the maintenance deadline and claiming an idle
// host atomic in both directions.
#[derive(Default)]
struct HostActivity {
    requests: usize,
    update: Option<UpdateHold>,
    clients: HashMap<String, ConnectedClient>,
    reconnecting: HashMap<(String, String), Instant>,
}

impl HostActivity {
    fn update_remaining(&self, now: Instant) -> Option<Duration> {
        self.update
            .as_ref()?
            .expires_at
            .checked_duration_since(now)
            .filter(|d| !d.is_zero())
    }

    fn reconnecting(&mut self, now: Instant) -> bool {
        self.reconnecting.retain(|_, deadline| *deadline > now);
        !self.reconnecting.is_empty()
    }

    fn disconnect(&mut self, conn_id: &str, now: Instant) {
        let Some(client) = self.clients.remove(conn_id) else {
            return;
        };
        if let Some(id) = client.recording_id {
            self.reconnecting(now);
            self.reconnecting
                .insert((client.device_id, id), now + Duration::from_secs(15));
        }
    }
}

struct HostRuntimeSettings {
    selected_device: String,
    selected_language: String,
    family: String,
    model: String,
    label: String,
}

struct HostShared {
    product_name: String,
    host_name: String,
    identity: HostIdentity,
    addresses: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    handshake_timeout: Duration,
    keepalive_interval: Duration,
    work_queue_timeout: Duration,
    backend: Arc<dyn SpeechBackend>,
    registry: Arc<DeviceRegistry>,
    code_pairing: Arc<CodePairingManager>,
    approval_pairing: Arc<ApprovalPairingManager>,
    history_broker: Arc<HistoryBroker>,
    record_store: Option<Arc<HostRecordStore>>,
    file_decode: Option<Arc<FileDecodeService>>,
    mcp_session: Option<Arc<PeerMcpSessionManager>>,
    ai: Option<Arc<HostAi>>,
    stats: Option<Arc<dyn HostStatsSink>>,
    stats_reader: Semaphore,
    runtime_controller: Option<Arc<dyn RemoteHostRuntimeController>>,
    tailscale: Option<Arc<Tailnet>>,
    allow_tailscale_pairing: watch::Sender<bool>,
    available_models: Vec<HostModelInfo>,
    supported_devices: Vec<String>,
    supported_languages: Vec<String>,
    allow_model_management: AtomicBool,
    keep_records: AtomicBool,
    engine_settled: AtomicBool,
    engine_generation: AtomicU64,
    engine_updates: HostEngineUpdates,
    handshake_slots: Arc<Semaphore>,
    connection_slots: Arc<Semaphore>,
    work_active_slots: Arc<Semaphore>,
    work_queued_count: AtomicUsize,
    max_queued_jobs: usize,
    active_jobs: AtomicUsize,
    started: Instant,
    transcriptions: AtomicUsize,
    errors: AtomicUsize,
    runtime_settings: Mutex<HostRuntimeSettings>,
    activity: Mutex<HostActivity>,
    shutdown_rx: watch::Receiver<bool>,
}

/// Covers admission, queuing and sending the reply. A worker that outlives
/// the socket still has its own active job guard.
struct InFlightRequest<'a>(&'a HostShared);

impl Drop for InFlightRequest<'_> {
    fn drop(&mut self) {
        self.0.activity().requests -= 1;
    }
}

impl HostShared {
    fn begin_request(&self) -> InFlightRequest<'_> {
        self.activity().requests += 1;
        InFlightRequest(self)
    }

    fn activity(&self) -> std::sync::MutexGuard<'_, HostActivity> {
        self.activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_update_held(&self) -> bool {
        self.activity().update_remaining(Instant::now()).is_some()
    }

    fn engine_settled(&self) -> bool {
        self.engine_settled.load(Ordering::Acquire) && !self.engine_updates.loading()
    }

    fn engine_identity(&self) -> String {
        let rt = self
            .runtime_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation_num = self.engine_generation.load(Ordering::Acquire);
        let info = self.backend.runtime_info();
        format!(
            "{}:{}:{generation_num}:{}",
            rt.family, rt.model, info.generation
        )
    }

    fn describe_engine(&self) -> Value {
        let info = self.backend.runtime_info();
        let rt = self
            .runtime_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let available = info.state == ReadyState::Ready;
        let device = info
            .active_device
            .map(|d| d.label().to_owned())
            .unwrap_or_else(|| rt.selected_device.clone());
        let model = info.model_key.unwrap_or_else(|| rt.model.clone());
        let label = info.model_label.unwrap_or_else(|| rt.label.clone());
        let family = ow_core::catalog::find_speech_model(&model)
            .map_or(rt.family.as_str(), |entry| entry.backend);
        // Device diagnostics can contain installation paths and driver errors.
        let status = if available { "ready" } else { "not loaded" };
        json!({
            "family": family,
            "model": model,
            "label": label,
            "device": device,
            "streaming": available && self.backend.capabilities().native_streaming,
            "available": available,
            "status": status,
        })
    }

    async fn snapshot(&self) -> HostSnapshot {
        let info = self.backend.runtime_info();
        if let Some(ctrl) = self.runtime_controller.clone() {
            let model = info.model_key.clone().unwrap_or_default();
            let active = info.active_device.map(|d| d.label());
            // Never inspect the installed files on the streaming executor.
            if let Ok(Some(snapshot)) =
                tokio::task::spawn_blocking(move || ctrl.snapshot(&model, active)).await
            {
                return snapshot;
            }
        }
        let rt = self
            .runtime_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        HostSnapshot {
            models: self.available_models.clone(),
            runtime: json!({
                "family": rt.family,
                "model": info.model_key.as_ref().unwrap_or(&rt.model),
                "selected": {"device":rt.selected_device, "language":rt.selected_language},
                "devices":self.supported_devices, "compute_types":{},
                "languages":self.supported_languages, "gpu":{}, "dependencies":[],
            }),
        }
    }

    /// Public discovery and probes only expose the current shared engine.
    /// GPU names, host settings and diagnostics belong to authenticated clients.
    fn discovery_engine(&self) -> Value {
        let desc = self.describe_engine();
        let available =
            desc["available"] == true && self.engine_settled() && !self.is_update_held();
        json!({
            "label": desc["label"],
            "device": desc["device"],
            "available": available,
            "family": desc["family"],
        })
    }

    async fn probe_message(&self) -> Value {
        let enabled = *self.allow_tailscale_pairing.borrow();
        let pairing = if enabled && let Some(net) = &self.tailscale {
            net.probe_pairing().await && *self.allow_tailscale_pairing.borrow()
        } else {
            false
        };
        json!({
            "type": "probe",
            "protocol": PROTOCOL_VERSION,
            "host": { "name": self.host_name },
            "engine": self.discovery_engine(),
            "tailscale_pairing": pairing,
            "approval": true,
        })
    }

    /// Add a piece of work to this computer's statistics.
    fn count(&self, device: &PairedDevice, kind: &'static str, fill: impl FnOnce(&mut HostWork)) {
        if let Some(stats) = &self.stats {
            let mut work = HostWork {
                kind,
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                success: true,
                ..HostWork::default()
            };
            fill(&mut work);
            stats.record(work);
        }
    }

    fn engine_label(&self) -> String {
        self.describe_engine()["label"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn ready_message(&self, device: &PairedDevice) -> Value {
        let snapshot = self.snapshot().await;
        let mut engine = self.describe_engine();
        let maintenance = self.is_update_held();
        let settled = self.engine_settled();
        if maintenance || !settled {
            engine["available"] = Value::Bool(false);
            engine["status"] = Value::String(if maintenance {
                host_update_message(&self.product_name)
            } else {
                ENGINE_LOADING_MESSAGE.to_owned()
            });
        }

        let manages = self.allow_model_management.load(Ordering::Acquire);
        let mut caps = Map::new();
        caps.insert("model_management".to_owned(), Value::Bool(manages));
        caps.insert("runtime_installation".to_owned(), Value::Bool(manages));
        caps.insert("engine_controls".to_owned(), Value::Bool(true));
        caps.insert(
            "recognition_hints".to_owned(),
            Value::Bool(
                self.backend.capabilities().recognition_support
                    == ow_engine::backend::RecognitionSupport::Model,
            ),
        );
        caps.insert("recording_activity".to_owned(), Value::Bool(true));
        caps.insert("host_stats".to_owned(), Value::Bool(self.stats.is_some()));

        if let Some(mcp) = &self.mcp_session {
            caps.insert(
                "mcp_control".to_owned(),
                Value::Bool(mcp.allowed(&device.id)),
            );
        }

        let mut services = None;
        if let Some(ai) = &self.ai {
            let (switches, about) = ai.advertised();
            caps.extend(switches);
            services = Some(about);
        }

        caps.insert(
            "file_decode".into(),
            Value::Bool(self.file_decode.is_some()),
        );
        let mut ready = Map::new();
        if let Some(about) = services {
            ready.insert("ai".to_owned(), about);
        }
        ready.insert("type".to_owned(), Value::String("ready".to_owned()));
        ready.insert("host".to_owned(), self.host_info());
        ready.insert(
            "device".to_owned(),
            json!({
                "id": device.id,
                "name": device.name,
            }),
        );
        ready.insert("engine".to_owned(), engine);
        ready.insert(
            "models".to_owned(),
            serde_json::to_value(snapshot.models).unwrap_or_else(|_| json!([])),
        );
        ready.insert("runtime".to_owned(), snapshot.runtime);

        if let Some(store) = &self.record_store {
            let enabled = self.keep_records.load(Ordering::Acquire);
            caps.insert("records".to_owned(), Value::Bool(enabled));
            if store.supports_walkthroughs() {
                caps.insert("walkthrough_records".to_owned(), Value::Bool(enabled));
            }
            ready.insert("capabilities".to_owned(), Value::Object(caps));
            ready.insert("records".to_owned(), store.summary(device));
        } else {
            ready.insert("capabilities".to_owned(), Value::Object(caps));
        }

        Value::Object(ready)
    }

    fn host_info(&self) -> Value {
        let mut addresses = (self.addresses)();
        if let Some(net) = &self.tailscale {
            addresses = net.host_addresses(&addresses);
        }
        json!({
            "name": self.host_name,
            "fingerprint": self.identity.fingerprint,
            "addresses": addresses,
        })
    }

    fn prepare_update(&self, reserve_local: impl FnOnce(&Arc<Instant>) -> bool) -> Value {
        if !self.engine_settled() {
            return json!({"reason": "The speech host is starting or reloading"});
        }
        let mut activity = self.activity();
        let now = Instant::now();
        if activity.update_remaining(now).is_some() {
            return json!({"reason": "Another update already reserved the host"});
        }
        if activity.reconnecting(now)
            || activity.requests > 0
            || self.active_jobs.load(Ordering::Acquire) > 0
            || self.ai.as_ref().is_some_and(|ai| ai.busy())
            || activity.clients.values().any(|c| c.recording_id.is_some())
        {
            return json!({"reason": "A paired client is recording or using the speech host"});
        }
        if activity.clients.values().any(|c| !c.reports_recording) {
            return json!({"reason": "A connected client cannot report its recording state"});
        }

        let mut token_bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut token_bytes);
        let token = hex_encode_lower(&token_bytes);
        let expires_at = Arc::new(Instant::now() + Duration::from_secs(60));
        if !reserve_local(&expires_at) {
            return json!({"reason": "RustyWhisper is in use on this computer"});
        }
        activity.update = Some(UpdateHold {
            token: token.clone(),
            expires_at,
        });
        json!({"token": token, "expires_in": 60.0})
    }

    fn cancel_update(&self, token: &str) -> bool {
        let mut activity = self.activity();
        if activity.update.as_ref().is_some_and(|h| h.token == token) {
            activity.update = None;
            return true;
        }
        false
    }

    fn update_status(&self) -> UpdateHoldStatus {
        let mut activity = self.activity();
        let now = Instant::now();
        let expires_in_s = activity.update_remaining(now).map(|d| d.as_secs_f64());
        UpdateHoldStatus {
            active: expires_in_s.is_some(),
            expires_in_s,
            active_recordings: activity
                .clients
                .values()
                .filter(|c| c.recording_id.is_some())
                .count(),
            reconnecting_recording: activity.reconnecting(now),
            untracked_clients: activity
                .clients
                .values()
                .filter(|c| !c.reports_recording)
                .count(),
            active_requests: activity.requests,
            active_jobs: self.active_jobs.load(Ordering::Acquire),
        }
    }
}

/// Running Remote Engine TLS WebSocket host server.
pub struct RemoteHostServer {
    local_addr: SocketAddr,
    shared: Arc<HostShared>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
}

impl RemoteHostServer {
    /// Starts listening for TLS WebSocket connections on `config.bind_addr`.
    pub async fn start(
        config: RemoteHostConfig,
        backend: Arc<dyn SpeechBackend>,
    ) -> Result<Self, RemoteError> {
        let acceptor = config.identity.tls_acceptor()?;
        let listener = TcpListener::bind(config.bind_addr).await?;
        let local_addr = listener.local_addr()?;

        let registry = config.registry;
        let code_pairing = Arc::new(CodePairingManager::new());
        let approval_pairing = Arc::new(match config.approval_sender_check {
            Some(check) => ApprovalPairingManager::with_policy(check, config.approval_timeout),
            None => ApprovalPairingManager::with_policy(
                Arc::new(crate::discovery::allowed_sender),
                config.approval_timeout,
            ),
        });
        let history_broker = Arc::new(HistoryBroker::new(
            Arc::clone(&registry),
            HISTORY_QUERY_TIMEOUT,
        ));
        history_broker.start();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let info = backend.runtime_info();
        let initial_model = info.model_key.unwrap_or_else(|| "parakeet-v3".to_owned());
        let initial_label = info
            .model_label
            .unwrap_or_else(|| "Parakeet TDT 0.6B v3".to_owned());
        let initial_device = info
            .active_device
            .map(|d| d.label().to_owned())
            .unwrap_or_else(|| "auto".to_owned());

        let shared = Arc::new(HostShared {
            product_name: config.product_name,
            host_name: config.host_name,
            identity: config.identity,
            addresses: config
                .address_source
                .unwrap_or_else(|| Arc::new(move || config.addresses.clone())),
            handshake_timeout: config.handshake_timeout,
            keepalive_interval: config.keepalive_interval,
            work_queue_timeout: config.work_queue_timeout,
            backend,
            registry,
            code_pairing,
            approval_pairing,
            history_broker,
            record_store: config.record_store,
            file_decode: config.file_decode,
            mcp_session: config.mcp_session,
            ai: config.ai,
            stats: config.stats,
            stats_reader: Semaphore::new(1),
            runtime_controller: config.runtime_controller,
            tailscale: config.tailscale,
            allow_tailscale_pairing: watch::channel(config.allow_tailscale_pairing).0,
            available_models: config.available_models,
            supported_devices: config.supported_devices,
            supported_languages: config.supported_languages,
            allow_model_management: AtomicBool::new(config.allow_model_management),
            keep_records: AtomicBool::new(config.keep_records),
            engine_settled: AtomicBool::new(config.engine_settled),
            engine_generation: AtomicU64::new(0),
            engine_updates: config.engine_updates,
            handshake_slots: Arc::new(Semaphore::new(config.max_handshakes.max(1))),
            connection_slots: Arc::new(Semaphore::new(config.max_connections.max(1))),
            work_active_slots: Arc::new(Semaphore::new(config.max_active_jobs.max(1))),
            work_queued_count: AtomicUsize::new(0),
            max_queued_jobs: config.max_queued_jobs,
            active_jobs: AtomicUsize::new(0),
            started: Instant::now(),
            transcriptions: AtomicUsize::new(0),
            errors: AtomicUsize::new(0),
            runtime_settings: Mutex::new(HostRuntimeSettings {
                selected_device: initial_device,
                selected_language: "auto".to_owned(),
                family: "parakeet".to_owned(),
                model: initial_model,
                label: initial_label,
            }),
            activity: Mutex::default(),
            shutdown_rx: shutdown_rx.clone(),
        });

        let accept_shared = Arc::clone(&shared);
        let mut accept_shutdown = shutdown_rx;
        let accept_task = tokio::spawn(async move {
            info!("Remote engine host listening on {local_addr}");
            let mut prune_uploads = tokio::time::interval(Duration::from_secs(60));
            loop {
                tokio::select! {
                    _ = accept_shutdown.changed() => {
                        if *accept_shutdown.borrow() {
                            break;
                        }
                    }
                    _ = prune_uploads.tick(), if accept_shared.file_decode.is_some() => {
                        if let Some(service) = &accept_shared.file_decode { service.prune(); }
                    }
                    accepted = listener.accept() => {
                        let Ok((tcp, peer_addr)) = accepted else {
                            continue;
                        };
                        let local = tcp.local_addr().ok();
                        let acc = acceptor.clone();
                        let st = Arc::clone(&accept_shared);
                        tokio::spawn(async move {
                            match accept_tls_ws(&acc, tcp, st.handshake_timeout).await {
                                Ok(ws) => {
                                    handle_connection(ws, peer_addr, local, st).await;
                                }
                                Err(err) => {
                                    debug!("Remote host rejected/failed TLS WS handshake from {peer_addr}: {err}");
                                }
                            }
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shared,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.local_addr.port()
    }

    /// The name paired computers see.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.shared.host_name
    }

    #[must_use]
    pub fn fingerprint(&self) -> &str {
        &self.shared.identity.fingerprint
    }

    #[must_use]
    pub fn registry(&self) -> Arc<DeviceRegistry> {
        Arc::clone(&self.shared.registry)
    }

    #[must_use]
    pub fn code_pairing(&self) -> Arc<CodePairingManager> {
        Arc::clone(&self.shared.code_pairing)
    }

    #[must_use]
    pub fn approval_pairing(&self) -> Arc<ApprovalPairingManager> {
        Arc::clone(&self.shared.approval_pairing)
    }

    #[must_use]
    pub fn history_broker(&self) -> Arc<HistoryBroker> {
        Arc::clone(&self.shared.history_broker)
    }

    pub fn set_engine_settled(&self, settled: bool) {
        self.shared.engine_settled.store(settled, Ordering::Release);
    }

    /// Read the active engine at query time, even after a host-side model change.
    pub fn discovery_engine_source(&self) -> Arc<dyn Fn() -> Value + Send + Sync> {
        let shared = Arc::clone(&self.shared);
        Arc::new(move || shared.discovery_engine())
    }

    pub fn set_keep_records(&self, keep: bool) {
        self.shared.keep_records.store(keep, Ordering::Release);
    }

    pub fn set_model_management(&self, allowed: bool) {
        self.shared
            .allow_model_management
            .store(allowed, Ordering::Release);
    }

    pub fn set_tailscale_pairing(&self, enabled: bool) {
        self.shared
            .allow_tailscale_pairing
            .send_if_modified(|current| {
                let changed = *current != enabled;
                *current = enabled;
                changed
            });
    }

    /// Wake idle sockets after a local runtime change. Requests already in
    /// flight finish before their handler checks the new engine identity.
    pub fn engine_changed(&self) {
        self.shared.engine_updates.notify();
    }

    /// Invalidate existing ready frames even when the decoder generation is
    /// unchanged, e.g. after a language or transcript style change in place.
    /// Call [`Self::engine_changed`] afterwards to notify idle sockets too.
    pub fn bump_engine_identity(&self) {
        self.shared.engine_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn prepare_update(&self) -> Value {
        self.shared.prepare_update(|_| true)
    }

    /// Called under the host activity lock. The desktop gate keeps only a weak
    /// reference to the deadline, so the host owns the entire reservation.
    pub fn prepare_update_with_local_gate(
        &self,
        reserve_local: impl FnOnce(&Arc<Instant>) -> bool,
    ) -> Value {
        self.shared.prepare_update(reserve_local)
    }

    /// Omarchy control response, including availability of the shared speech model.
    #[must_use]
    pub fn desktop_update_status(&self) -> Value {
        let status = self.update_status();
        let ready = !status.active
            && self.shared.engine_settled()
            && self.shared.describe_engine()["available"] == true;
        json!({
            "running": true,
            "engine_ready": ready,
            "recordings": status.active_recordings,
            "requests": status.active_requests,
            "untracked_clients": status.untracked_clients,
            "reconnecting_recording": status.reconnecting_recording,
            "maintenance": status.active,
        })
    }

    pub fn cancel_update(&self, token: &str) -> bool {
        self.shared.cancel_update(token)
    }

    #[must_use]
    pub fn update_status(&self) -> UpdateHoldStatus {
        self.shared.update_status()
    }

    /// Returns the IDs of currently connected paired devices.
    #[must_use]
    pub fn connected_device_ids(&self) -> Vec<String> {
        self.shared
            .activity()
            .clients
            .values()
            .map(|c| c.device_id.clone())
            .collect()
    }

    #[must_use]
    pub fn session(&self) -> HostSession {
        let engine = self.shared.describe_engine();
        let connected_ids = self.connected_device_ids();
        let mut connected: Vec<_> = self
            .shared
            .registry
            .list()
            .into_iter()
            .filter(|device| connected_ids.contains(&device.id))
            .map(|device| (device.id, device.name))
            .collect();
        connected.sort_by_cached_key(|(_, name)| name.to_lowercase());
        HostSession {
            sharing_running: true,
            engine_label: engine["label"].as_str().unwrap_or_default().to_owned(),
            engine_device: engine["device"].as_str().unwrap_or_default().to_owned(),
            uptime_seconds: self.shared.started.elapsed().as_secs(),
            session_transcriptions: self.shared.transcriptions.load(Ordering::Relaxed),
            session_errors: self.shared.errors.load(Ordering::Relaxed),
            busy_count: self.shared.active_jobs.load(Ordering::Acquire),
            connected,
        }
    }

    /// Stops sharing, cancels pending pairing requests, removes history peers, and shuts down
    /// the TLS listener.
    pub async fn stop(mut self) {
        self.shared.history_broker.remove(None);
        self.shared.code_pairing.close();
        self.shared.approval_pairing.stop_all();
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.accept_task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for RemoteHostServer {
    fn drop(&mut self) {
        self.shared.activity().update = None;
        self.shared.code_pairing.close();
        self.shared.approval_pairing.stop_all();
        let _ = self.shutdown_tx.send(true);
    }
}

// ---------------------------------------------------------------------------
// Connection Handling
// ---------------------------------------------------------------------------

async fn send_compact(ws: &mut ServerWsStream, value: &Value) -> Result<(), RemoteError> {
    let text = dumps_compact(value)?;
    ws.send(Message::Text(text.into()))
        .await
        .map_err(|e| RemoteError::WebSocket(e.to_string()))
}

/// How long a closing link waits for the client to hang up first.
const CLOSE_GRACE: Duration = Duration::from_secs(1);

async fn send_close(ws: &mut ServerWsStream, code: u16, reason: &str) {
    let _ = ws
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.to_owned().into(),
        })))
        .await;
    // Read until the client hangs up. Dropping the socket with its bytes unread
    // resets the link, and on Windows that discards the close frame just sent.
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while let Some(Ok(_)) = ws.next().await {}
    })
    .await;
}

async fn handle_connection(
    mut ws: ServerWsStream,
    peer_addr: SocketAddr,
    local_addr: Option<SocketAddr>,
    shared: Arc<HostShared>,
) {
    let Ok(handshake_permit) = Arc::clone(&shared.handshake_slots).try_acquire_owned() else {
        let _ = send_compact(
            &mut ws,
            &json!({
                "type": "error",
                "code": CODE_BUSY,
                "message": "The host is busy. Try again shortly.",
                "retry_after_ms": 1000
            }),
        )
        .await;
        send_close(&mut ws, CLOSE_BUSY, "host busy").await;
        return;
    };

    let first_msg = match tokio::time::timeout(shared.handshake_timeout, ws.next()).await {
        Ok(Some(Ok(msg))) => msg,
        Ok(Some(Err(_))) | Ok(None) => return,
        Err(_) => {
            send_close(&mut ws, CLOSE_TIMEOUT, "handshake timeout").await;
            return;
        }
    };

    let Message::Text(first_text) = first_msg else {
        send_close(&mut ws, CLOSE_BAD_REQUEST, "expected hello").await;
        return;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(first_text.as_str()) else {
        send_close(&mut ws, CLOSE_BAD_REQUEST, "expected hello").await;
        return;
    };
    let Some(obj) = parsed.as_object() else {
        send_close(&mut ws, CLOSE_BAD_REQUEST, "expected hello").await;
        return;
    };

    let msg_type = obj.get("type").and_then(Value::as_str).unwrap_or("");

    // `probe` is answered BEFORE the protocol version check, then closed 1000.
    if msg_type == "probe" {
        let _ = send_compact(&mut ws, &shared.probe_message().await).await;
        send_close(&mut ws, CLOSE_NORMAL, "").await;
        return;
    }

    // Any other message must speak protocol version 1.
    if !is_protocol_v1(obj.get("protocol")) {
        let _ = send_compact(
            &mut ws,
            &json!({
                "type": "error",
                "code": CODE_PROTOCOL,
                "message": format!(
                    "This host speaks remote engine protocol 1; update {} on both computers.",
                    shared.product_name
                )
            }),
        )
        .await;
        send_close(&mut ws, CLOSE_BAD_REQUEST, "protocol version").await;
        return;
    }

    match msg_type {
        "pair" => {
            handle_pair(&mut ws, &parsed, peer_addr, local_addr, &shared).await;
        }
        "pair_request" => {
            handle_pair_request(&mut ws, &parsed, peer_addr, &shared).await;
        }
        "hello" => {
            handle_hello(ws, &parsed, handshake_permit, shared).await;
        }
        _ => {
            send_close(&mut ws, CLOSE_BAD_REQUEST, "expected hello").await;
        }
    }
}

async fn handle_pair(
    ws: &mut ServerWsStream,
    msg: &Value,
    peer_addr: SocketAddr,
    local_addr: Option<SocketAddr>,
    shared: &HostShared,
) {
    let raw_name = msg.get("device_name").and_then(Value::as_str).unwrap_or("");
    let is_tailscale = msg.get("tailscale").and_then(Value::as_bool) == Some(true);

    let (device_name, via) = if is_tailscale {
        let mut trust = shared.allow_tailscale_pairing.subscribe();
        let Some(net) = shared.tailscale.as_ref().filter(|_| *trust.borrow()) else {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": "tailscale_refused",
                    "message": "This host doesn't pair over Tailscale without a code. Enter the pairing code shown there instead."
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, "tailscale_refused").await;
            return;
        };
        // Switching trust off or stopping the host cancels a lookup in flight.
        let mut shutdown = shared.shutdown_rx.clone();
        let peer_id = if let Some(local) = local_addr {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|v| *v) => None,
                _ = trust.changed() => None,
                result = net.verify(peer_addr.ip(), local.ip()) => result,
            }
        } else {
            None
        };
        let Some(identity) = peer_id else {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": "tailscale_refused",
                    "message": "This host only lets its owner's own Tailscale computers pair without a code. Enter the pairing code shown there instead."
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, "tailscale_refused").await;
            return;
        };
        let chosen = if raw_name.trim().is_empty() {
            identity.name
        } else {
            raw_name.to_owned()
        };
        (chosen, "tailscale")
    } else {
        let code = msg.get("code").and_then(Value::as_str).unwrap_or("");
        match shared.code_pairing.verify(code) {
            CodeVerifyOutcome::Matched => (raw_name.to_owned(), "code"),
            CodeVerifyOutcome::Closed {
                code: err_code,
                message,
            }
            | CodeVerifyOutcome::Wrong {
                code: err_code,
                message,
                ..
            } => {
                let _ = send_compact(
                    ws,
                    &json!({
                        "type": "error",
                        "code": err_code,
                        "message": message
                    }),
                )
                .await;
                send_close(ws, CLOSE_UNAUTHORIZED, err_code).await;
                return;
            }
        }
    };

    let (device, token) = shared.registry.add_device(&device_name, via);
    let _ = send_compact(
        ws,
        &json!({
            "type": "paired",
            "token": token,
            "device_id": device.id,
            "host": shared.host_info(),
        }),
    )
    .await;
    send_close(ws, CLOSE_NORMAL, "").await;
}

async fn handle_pair_request(
    ws: &mut ServerWsStream,
    msg: &Value,
    peer_addr: SocketAddr,
    shared: &HostShared,
) {
    let raw_name = msg.get("device_name").and_then(Value::as_str).unwrap_or("");
    let sender = peer_addr.ip().to_string();

    let admitted = match shared
        .approval_pairing
        .admit(&sender, raw_name, &shared.host_name)
    {
        Ok(a) => a,
        Err(refusal) => {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": refusal.code,
                    "message": refusal.message
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, refusal.code).await;
            return;
        }
    };

    let request_id = admitted.id.clone();
    let timeout_s = shared.approval_pairing.timeout().as_secs();
    if send_compact(
        ws,
        &json!({
            "type": "pair_commit",
            "commit": admitted.commit_hex,
            "timeout_s": timeout_s,
        }),
    )
    .await
    .is_err()
    {
        shared.approval_pairing.clear_request(&request_id);
        return;
    }

    // Wait up to 10s for client's pair_nonce.
    let nonce_msg = match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
        Ok(Some(Ok(Message::Text(txt)))) => txt,
        _ => {
            shared.approval_pairing.clear_request(&request_id);
            send_close(ws, CLOSE_BAD_REQUEST, "expected pair_nonce").await;
            return;
        }
    };

    let client_nonce = serde_json::from_str::<Value>(nonce_msg.as_str())
        .ok()
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("pair_nonce"))
        .and_then(|v| v.get("nonce").and_then(Value::as_str).map(str::to_owned))
        .and_then(|hex| hex_decode(&hex))
        .filter(|bytes| bytes.len() == PAIRING_NONCE_BYTES);

    let Some(client_nonce) = client_nonce else {
        shared.approval_pairing.clear_request(&request_id);
        send_close(ws, CLOSE_BAD_REQUEST, "expected pair_nonce").await;
        return;
    };

    if shared
        .approval_pairing
        .reveal_and_compute_sas(&request_id, &client_nonce, &shared.identity.fingerprint)
        .is_none()
    {
        shared.approval_pairing.clear_request(&request_id);
        return;
    }

    if send_compact(
        ws,
        &json!({
            "type": "pair_reveal",
            "nonce": hex_encode_lower(&admitted.host_nonce),
        }),
    )
    .await
    .is_err()
    {
        shared.approval_pairing.clear_request(&request_id);
        return;
    }

    // Wait for owner's decision, client cancel/close, host stop, or timeout.
    let timeout = shared.approval_pairing.timeout();
    let mut decision_rx = admitted.decision_rx;
    let mut shutdown_rx = shared.shutdown_rx.clone();

    let decision = tokio::select! {
        res = &mut decision_rx => res.unwrap_or(ApprovalDecision::Stopped),
        _ = tokio::time::sleep(timeout) => ApprovalDecision::Timeout,
        _ = shutdown_rx.changed() => ApprovalDecision::Stopped,
        client_evt = ws.next() => {
            match client_evt {
                Some(Ok(Message::Text(_))) | Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    ApprovalDecision::Canceled
                }
                _ => ApprovalDecision::Canceled,
            }
        }
    };

    shared.approval_pairing.clear_request(&request_id);

    match decision {
        ApprovalDecision::Allowed => {
            let (device, token) = shared.registry.add_device(raw_name, "approval");
            let _ = send_compact(
                ws,
                &json!({
                    "type": "paired",
                    "token": token,
                    "device_id": device.id,
                    "host": shared.host_info(),
                }),
            )
            .await;
            send_close(ws, CLOSE_NORMAL, "").await;
        }
        ApprovalDecision::Denied => {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": "pair_denied",
                    "message": format!("{} declined the request.", shared.host_name)
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, "pair_denied").await;
        }
        ApprovalDecision::Stopped => {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": "pair_closed",
                    "message": format!("{} stopped sharing its engine.", shared.host_name)
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, "pair_closed").await;
        }
        ApprovalDecision::Timeout => {
            let _ = send_compact(
                ws,
                &json!({
                    "type": "error",
                    "code": "pair_timeout",
                    "message": format!("Nobody answered on {}. Try again while someone is at it, or pair with a code.", shared.host_name)
                }),
            )
            .await;
            send_close(ws, CLOSE_UNAUTHORIZED, "pair_timeout").await;
        }
        ApprovalDecision::Canceled => {
            let _ = ws.close(None).await;
        }
    }
}

async fn handle_hello(
    mut ws: ServerWsStream,
    msg: &Value,
    handshake_permit: tokio::sync::OwnedSemaphorePermit,
    shared: Arc<HostShared>,
) {
    let token = msg
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let Some(device) = shared.registry.authenticate(&token) else {
        let _ = send_compact(
            &mut ws,
            &json!({
                "type": "error",
                "code": CODE_UNAUTHORIZED,
                "message": "This computer isn't paired with the host anymore. Pair it again."
            }),
        )
        .await;
        send_close(&mut ws, CLOSE_UNAUTHORIZED, "unauthorized").await;
        return;
    };

    shared.registry.touch_last_seen(&device.id);

    // Trade handshake slot for connection slot.
    let Ok(_conn_permit) = Arc::clone(&shared.connection_slots).try_acquire_owned() else {
        let _ = send_compact(
            &mut ws,
            &json!({
                "type": "error",
                "code": CODE_BUSY,
                "message": "The host is busy. Try again shortly.",
                "retry_after_ms": 1000
            }),
        )
        .await;
        send_close(&mut ws, CLOSE_BUSY, "host busy").await;
        return;
    };
    drop(handshake_permit);

    if *shared.shutdown_rx.borrow() {
        send_close(&mut ws, CLOSE_GOING_AWAY, "host stopped sharing").await;
        return;
    }

    let conn_id = Uuid::new_v4().simple().to_string()[..8].to_owned();

    // Direct history channel (`purpose == "history"`).
    if msg.get("purpose").and_then(Value::as_str) == Some("history") {
        let history_enabled = msg
            .get("history_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        handle_history_channel(ws, device, conn_id, token, history_enabled, shared).await;
        return;
    }

    let reports_recording = msg
        .get("capabilities")
        .and_then(Value::as_object)
        .and_then(|c| c.get("recording_activity"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut engine_updates = shared.engine_updates.changes.subscribe();
    let initial_engine_id = shared.engine_identity();
    {
        shared.activity().clients.insert(
            conn_id.clone(),
            ConnectedClient {
                device_id: device.id.clone(),
                reports_recording,
                recording_id: None,
            },
        );
    }

    let ready = shared.ready_message(&device).await;
    // Collecting the model list and host addresses can span an engine change.
    // Never publish a stale snapshot, even if the change notification is still queued.
    if shared.engine_identity() != initial_engine_id {
        cleanup_client(&shared, &conn_id);
        send_close(&mut ws, CLOSE_ENGINE_CHANGED, "engine changed").await;
        return;
    }
    if send_compact(&mut ws, &ready).await.is_err() {
        cleanup_client(&shared, &conn_id);
        return;
    }

    // Each socket owns its own decoder handles. Closing it cancels them even
    // if the client never sent cancel_stream or the task was interrupted.
    let mut active_streams = HostStreams::default();
    // Requests that arrived while an earlier one was being answered.
    let mut waiting: VecDeque<Message> = VecDeque::new();
    let mut ping_interval = tokio::time::interval(shared.keepalive_interval);
    ping_interval.tick().await;
    let mut awaiting_pong = false;
    let mut shutdown_rx = shared.shutdown_rx.clone();

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    send_close(&mut ws, CLOSE_GOING_AWAY, "host stopped sharing").await;
                    break;
                }
            }
            _ = engine_updates.changed() => {
                if shared.engine_identity() != initial_engine_id {
                    send_close(&mut ws, CLOSE_ENGINE_CHANGED, "engine changed").await;
                    break;
                }
            }
            _ = ping_interval.tick() => {
                if awaiting_pong {
                    warn!("Remote client {} keepalive pong timed out", device.name);
                    send_close(&mut ws, CLOSE_GOING_AWAY, "keepalive timeout").await;
                    break;
                }
                if ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
                awaiting_pong = true;
            }
            next = next_message(&mut ws, &mut waiting) => {
                let Some(frame) = next else {
                    break;
                };
                match frame {
                    Message::Ping(payload) => {
                        if ws.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Pong(_) => {
                        awaiting_pong = false;
                    }
                    Message::Close(_) => break,
                    Message::Text(_) | Message::Binary(_) => {
                        let _request = shared.begin_request();
                        // Re-authenticate token on every request frame.
                        let Some(authed_device) = shared.registry.authenticate(&token) else {
                            send_close(&mut ws, CLOSE_UNAUTHORIZED, "device removed").await;
                            break;
                        };

                        let started = Instant::now();
                        let (raw_bytes, is_binary) = match frame {
                            Message::Binary(b) => (b.to_vec(), true),
                            Message::Text(t) => (t.as_bytes().to_vec(), false),
                            _ => unreachable!(),
                        };

                        let unpacked = match unpack_frame(&raw_bytes, is_binary) {
                            Ok(u) => u,
                            Err(err) => {
                                let _ = send_compact(
                                    &mut ws,
                                    &json!({
                                        "id": Value::Null,
                                        "error": err.to_string(),
                                        "code": CODE_BAD_REQUEST,
                                    }),
                                ).await;
                                continue;
                            }
                        };

                        let op = unpacked.header["op"].as_str().unwrap_or_default();
                        // File chunks contain arbitrary bytes, including odd-length frames.
                        // Never pass them to the PCM decoder.
                        if op.starts_with("file_decode_") {
                            let answer = answer_file(&shared, &authed_device, &initial_engine_id, unpacked.header, unpacked.payload);
                            let Some(mut reply) = while_connected(&mut ws, &mut waiting, answer).await else { break; };
                            stamp_host_time(&mut reply, started);
                            if send_compact(&mut ws, &reply).await.is_err() { break; }
                            awaiting_pong = false;
                            continue;
                        }
                        if ai_host::is_ai_op(op) {
                            // These can take minutes. A client that leaves meanwhile stops its own.
                            let answer = answer_ai(
                                &shared,
                                &authed_device,
                                &unpacked.header,
                                &unpacked.payload,
                            );
                            let Some(mut reply) =
                                while_connected(&mut ws, &mut waiting, answer).await
                            else {
                                break;
                            };
                            stamp_host_time(&mut reply, started);
                            if send_compact(&mut ws, &reply).await.is_err() {
                                break;
                            }
                            awaiting_pong = false;
                            continue;
                        }
                        // Only the wait is cancelable. Once a decoder or model operation
                        // starts it must hold its slot until the worker actually finishes.
                        let permit = if is_costly_op(op) {
                            let admission = admit_speech(&shared, &unpacked.header["id"]);
                            let slot = tokio::select! {
                                biased;
                                _ = shutdown_rx.changed() => {
                                    send_close(&mut ws, CLOSE_GOING_AWAY, "host stopped sharing").await;
                                    break;
                                }
                                slot = while_connected(&mut ws, &mut waiting, admission) => slot,
                            };
                            // The queue wait may have consumed a keepalive pong.
                            awaiting_pong = false;
                            match slot {
                                None => break,
                                Some(Err(reply)) => {
                                    if send_compact(&mut ws, &reply).await.is_err() { break; }
                                    continue;
                                }
                                Some(Ok(permit)) => Some(permit),
                            }
                        } else {
                            None
                        };
                        let (mut reply, close_engine_changed) = dispatch_request(
                            &shared,
                            &authed_device,
                            &conn_id,
                            &initial_engine_id,
                            unpacked.header,
                            unpacked.payload,
                            &mut active_streams,
                        ).await;
                        drop(permit);

                        stamp_host_time(&mut reply, started);

                        if send_compact(&mut ws, &reply).await.is_err() {
                            break;
                        }
                        if close_engine_changed {
                            send_close(&mut ws, CLOSE_ENGINE_CHANGED, "engine changed").await;
                            break;
                        }
                    }
                    Message::Frame(_) => {}
                }
            }
        }
    }

    cleanup_client(&shared, &conn_id);
}

fn stamp_host_time(reply: &mut Value, started: Instant) {
    if reply.get("result").is_some() {
        let ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        reply["host_ms"] = json!(ms);
    }
}

async fn next_message(ws: &mut ServerWsStream, waiting: &mut VecDeque<Message>) -> Option<Message> {
    if let Some(message) = waiting.pop_front() {
        return Some(message);
    }
    ws.next().await?.ok()
}

/// Run `work` while the client stays connected. `None` when it left, and the work stopped.
async fn while_connected<T>(
    ws: &mut ServerWsStream,
    waiting: &mut VecDeque<Message>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return Some(done),
            next = ws.next(), if waiting.is_empty() => match next {
                Some(Ok(Message::Ping(payload))) => {
                    ws.send(Message::Pong(payload)).await.ok()?;
                }
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                    waiting.push_back(message);
                }
                Some(Ok(Message::Pong(_) | Message::Frame(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
            },
        }
    }
}

async fn answer_file(
    shared: &Arc<HostShared>,
    device: &PairedDevice,
    initial_engine: &str,
    header: Value,
    payload: Vec<u8>,
) -> Value {
    let id = header["id"].clone();
    let Some(service) = shared.file_decode.clone() else {
        return coded_error(&id, CODE_UNSUPPORTED, "The host has no file decoder.");
    };
    let finish = header["op"] == "file_decode_finish";
    let permit = if finish {
        if shared.is_update_held() || !shared.engine_settled() {
            return coded_error(&id, CODE_ENGINE_RELOADING, ENGINE_LOADING_MESSAGE);
        }
        let Some(permit) = acquire_work_slot(shared).await else {
            return coded_error(&id, CODE_BUSY, "The host is busy.");
        };
        if shared.engine_identity() != initial_engine {
            return coded_error(
                &id,
                CODE_ENGINE_CHANGED,
                "The host switched speech engines.",
            );
        }
        Some(permit)
    } else {
        None
    };
    struct CancelOnDisconnect(ow_engine::CancellationSource);
    impl Drop for CancelOnDisconnect {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let guard = CancelOnDisconnect(ow_engine::CancellationSource::new());
    let token = guard.0.token();
    let owner = device.id.clone();
    let backend = Arc::clone(&shared.backend);
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        service.handle(&owner, &header, &payload, backend.as_ref(), &token)
    })
    .await
    .unwrap_or_else(|_| Err("File processing stopped.".into()));
    if finish {
        shared.count(device, "file_decode", |work| {
            work.host_seconds = started.elapsed().as_secs_f64();
            work.success = result.is_ok();
            work.engine_label = shared.engine_label();
            if let Ok(answer) = &result {
                work.audio_seconds = answer["duration_seconds"].as_f64().unwrap_or_default();
                work.words = answer["text"].as_str().map_or(0, count_words);
            }
        });
    }
    match result {
        Ok(data) => ok_result(&id, data),
        Err(error) => coded_error(&id, CODE_BAD_REQUEST, error),
    }
}

/// Answer an AI request and count it.
async fn answer_ai(
    shared: &HostShared,
    device: &PairedDevice,
    header: &Value,
    payload: &[u8],
) -> Value {
    let id = header.get("id").cloned().unwrap_or(Value::Null);
    let op = header["op"].as_str().unwrap_or_default();
    let Some(ai) = &shared.ai else {
        return coded_error(
            &id,
            CODE_UNSUPPORTED,
            "Update RustyWhisper on the host to use host AI services.",
        );
    };
    let kind = ai_host::stat_kind(op);
    if kind.is_some() && shared.is_update_held() {
        return coded_error(
            &id,
            CODE_ENGINE_RELOADING,
            host_update_message(&shared.product_name),
        );
    }
    let started = Instant::now();
    let result = ai.handle(op, header, payload, device).await;
    if let Some(kind) = kind {
        let answer = result.as_ref().ok();
        let named = |key: &str| {
            answer
                .and_then(|a| a[key].as_str())
                .filter(|s| !s.is_empty())
        };
        shared.count(device, kind, |work| {
            work.host_seconds = started.elapsed().as_secs_f64();
            work.engine_label = named("model")
                .or_else(|| named("provider"))
                .unwrap_or_default()
                .to_owned();
            work.success = answer.is_some();
            if kind == "text_cleanup" {
                work.words = count_words(named("text").unwrap_or_default());
            }
        });
    }
    match result {
        Ok(result) => ok_result(&id, result),
        Err(err) => controller_error_reply(&id, err),
    }
}

/// The statistics this host shows a paired computer.
async fn host_stats(shared: &HostShared, id: &Value, device_id: &str) -> Value {
    let Some(stats) = shared.stats.clone() else {
        return coded_error(id, CODE_UNSUPPORTED, "Host stats unavailable.");
    };
    // It reads the whole table, so one at a time and off the connection's thread.
    let Ok(_turn) = shared.stats_reader.try_acquire() else {
        return coded_error(id, CODE_BUSY, "Host stats are busy. Try again.");
    };
    let device_id = device_id.to_owned();
    match tokio::task::spawn_blocking(move || stats.snapshot(&device_id)).await {
        Ok(Ok(summary)) => ok_result(id, summary),
        Ok(Err(err)) => {
            warn!("Could not read host statistics: {err}");
            coded_error(id, "error", "Could not load host stats.")
        }
        Err(_) => coded_error(id, "error", "Could not load host stats."),
    }
}

fn cleanup_client(shared: &HostShared, conn_id: &str) {
    shared.activity().disconnect(conn_id, Instant::now());
    if let Some(mcp) = &shared.mcp_session {
        mcp.disconnect(conn_id);
    }
}

async fn handle_history_channel(
    mut ws: ServerWsStream,
    device: PairedDevice,
    conn_id: String,
    token: String,
    history_enabled: bool,
    shared: Arc<HostShared>,
) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    if let Err((code, reason)) = shared.history_broker.register_peer(
        device.id.clone(),
        conn_id.clone(),
        token,
        history_enabled,
        out_tx,
    ) {
        send_close(&mut ws, code, reason).await;
        return;
    }

    let ready_text = dumps_default(&json!({
        "type": "ready",
        "capabilities": {"client_history": true}
    }))
    .unwrap_or_default();
    if ws.send(Message::Text(ready_text.into())).await.is_err() {
        shared.history_broker.on_close(&device.id, &conn_id);
        return;
    }

    let mut shutdown_rx = shared.shutdown_rx.clone();
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    send_close(&mut ws, CLOSE_GOING_AWAY, "host stopped sharing").await;
                    break;
                }
            }
            out = out_rx.recv() => {
                let Some(cmd) = out else { break };
                match cmd {
                    HistoryPeerOutbound::SendText(txt) => {
                        if ws.send(Message::Text(txt.into())).await.is_err() {
                            break;
                        }
                    }
                    HistoryPeerOutbound::Close { code, reason } => {
                        send_close(&mut ws, code, &reason).await;
                        break;
                    }
                }
            }
            incoming = ws.next() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    Message::Text(txt) => {
                        if !shared
                            .history_broker
                            .on_result_text(&device.id, &conn_id, txt.as_str())
                        {
                            send_close(&mut ws, CLOSE_GOING_AWAY, "history connection closed").await;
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

    shared.history_broker.on_close(&device.id, &conn_id);
}

// ---------------------------------------------------------------------------
// Request Dispatcher
// ---------------------------------------------------------------------------

fn is_costly_op(op: &str) -> bool {
    matches!(
        op,
        "transcribe"
            | "stream"
            | "select_model"
            | "configure_runtime"
            | "model_catalog"
            | "download_model"
            | "install_runtime"
    )
}

fn coded_error(id: &Value, code: &str, error: impl Into<String>) -> Value {
    json!({"id": id, "code": code, "error": error.into()})
}

fn plain_error(id: &Value, error: impl Into<String>) -> Value {
    json!({"id": id, "error": error.into()})
}

fn ok_result(id: &Value, result: Value) -> Value {
    json!({"id": id, "result": result})
}

fn has_other_keys(header: &Value, allowed: &[&str]) -> bool {
    let Some(obj) = header.as_object() else {
        return true;
    };
    obj.keys().any(|k| !allowed.contains(&k.as_str()))
}

fn is_valid_recording_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

async fn dispatch_request(
    shared: &Arc<HostShared>,
    device: &PairedDevice,
    conn_id: &str,
    initial_engine_id: &str,
    header: Value,
    payload: Vec<u8>,
    active_streams: &mut HostStreams,
) -> (Value, bool) {
    let id = header.get("id").cloned().unwrap_or(Value::Null);
    let op = header.get("op").and_then(Value::as_str).unwrap_or("");

    // Recording activity reservations.
    if op == "recording_begin" || op == "recording_end" {
        let rec_id = header
            .get("recording_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !payload.is_empty() || !is_valid_recording_id(rec_id) {
            return (
                coded_error(&id, CODE_BAD_REQUEST, "Invalid recording ID"),
                false,
            );
        }
        let mut activity = shared.activity();
        let HostActivity {
            clients,
            reconnecting,
            update,
            ..
        } = &mut *activity;
        let Some(client) = clients.get_mut(conn_id).filter(|c| c.reports_recording) else {
            return (
                coded_error(&id, CODE_BAD_REQUEST, "Recording activity is disabled"),
                false,
            );
        };
        if op == "recording_begin"
            && update
                .as_ref()
                .is_some_and(|h| Instant::now() < *h.expires_at)
        {
            return (
                coded_error(
                    &id,
                    CODE_ENGINE_RELOADING,
                    host_update_message(&shared.product_name),
                ),
                false,
            );
        }
        if op == "recording_begin" {
            client.recording_id = Some(rec_id.to_owned());
            reconnecting.remove(&(client.device_id.clone(), rec_id.to_owned()));
        } else if client.recording_id.as_deref() == Some(rec_id) {
            client.recording_id = None;
        }
        return (ok_result(&id, json!({})), false);
    }

    if op == "host_stats" {
        if !payload.is_empty()
            || header.get("id").is_none()
            || has_other_keys(&header, &["id", "op"])
            || device.id.is_empty()
        {
            return (
                coded_error(&id, CODE_BAD_REQUEST, "Invalid stats request."),
                false,
            );
        }
        return (host_stats(shared, &id, &device.id).await, false);
    }

    // Records ops bypass work admission and audio payload decoding.
    if op.starts_with("records_") {
        let reply = dispatch_records(shared, &id, op, &header, &payload, device);
        if op == "records_commit" && reply.get("result").is_some() {
            shared.count(device, "record_stored", |_| {});
        }
        return (reply, false);
    }

    // MCP ops bypass work admission.
    if op == "mcp_state" || op == "mcp_configure" {
        return (
            dispatch_mcp(shared, &id, op, &header, device, conn_id),
            false,
        );
    }

    // Decode audio payload (empty payload decodes to empty Vec).
    let audio = match payload_audio(&payload) {
        Ok(samples) => samples,
        Err(err) => {
            return (
                json!({"id": id, "error": err.to_string(), "code": CODE_BAD_REQUEST}),
                false,
            );
        }
    };

    // Management operations (`configure_runtime`, `select_model`, `model_catalog`, etc.).
    match op {
        "configure_runtime" => {
            return (
                dispatch_configure_runtime(shared, &id, &header).await,
                false,
            );
        }
        "select_model" => {
            return (dispatch_select_model(shared, &id, &header).await, false);
        }
        "model_catalog" | "download_model" | "install_runtime" => {
            return (
                dispatch_model_management(shared, &id, op, &header).await,
                false,
            );
        }
        _ => {}
    }

    if (op == "transcribe" || op == "stream") && !shared.engine_settled() {
        return (
            coded_error(&id, CODE_ENGINE_RELOADING, ENGINE_LOADING_MESSAGE),
            false,
        );
    }

    if shared.engine_identity() != initial_engine_id {
        return (
            coded_error(
                &id,
                CODE_ENGINE_CHANGED,
                "The host switched speech engines. Reconnecting.",
            ),
            true,
        );
    }

    match op {
        "transcribe" => {
            let language = header
                .get("language")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let phrases = if shared.backend.capabilities().recognition_support
                == ow_engine::backend::RecognitionSupport::Model
            {
                header_phrases(&header)
            } else {
                Vec::new()
            };
            let backend = Arc::clone(&shared.backend);
            let started = Instant::now();
            let audio_seconds = audio.len() as f64 / f64::from(SAMPLE_RATE);
            let spoken_in = language.clone().unwrap_or_default();
            let opts = TranscribeOptions {
                language,
                phrases,
                cancel: ow_engine::CancellationToken::none(),
            };
            let result =
                tokio::task::spawn_blocking(move || backend.transcribe(&audio, &opts, None))
                    .await
                    .map_err(|e| format!("Transcription worker failed: {e}"))
                    .and_then(|res| res.map_err(|e| e.to_string()));
            let counter = if result.is_ok() {
                &shared.transcriptions
            } else {
                &shared.errors
            };
            counter.fetch_add(1, Ordering::Relaxed);
            shared.count(device, "transcribe", |work| {
                work.audio_seconds = audio_seconds;
                work.host_seconds = started.elapsed().as_secs_f64();
                work.engine_label = shared.engine_label();
                work.language = spoken_in;
                work.success = result.is_ok();
                work.words = result.as_ref().map_or(0, |t| count_words(&t.text));
            });
            match result {
                Ok(transcript) => {
                    let segments: Vec<Value> = transcript
                        .segments
                        .into_iter()
                        .map(|s| json!({"text": s.text, "start": s.start_s, "end": s.end_s}))
                        .collect();
                    (
                        ok_result(&id, json!({"text": transcript.text, "segments": segments})),
                        false,
                    )
                }
                Err(msg) => (plain_error(&id, msg), false),
            }
        }
        "stream" | "cancel_stream" => {
            let session = header
                .get("session")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let Some(session) = session else {
                return (plain_error(&id, "A stream needs a session id"), false);
            };
            if op == "cancel_stream" {
                active_streams.cancel(session);
                return (ok_result(&id, json!({})), false);
            }
            let finish = header["finish"].as_bool().unwrap_or(false);
            let result = active_streams
                .push(
                    &shared.backend,
                    session,
                    audio,
                    finish,
                    header["language"].as_str().unwrap_or("auto"),
                )
                .await;
            match result {
                Ok(events) => (ok_result(&id, json!({"events": events})), false),
                Err(message) => (plain_error(&id, message), false),
            }
        }
        "describe" => (ok_result(&id, shared.describe_engine()), false),
        other => (
            plain_error(&id, format!("Unknown operation: '{other}'")),
            false,
        ),
    }
}

struct ActiveJobGuard {
    _permit: tokio::sync::OwnedSemaphorePermit,
    counter: Arc<HostShared>,
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        self.counter.active_jobs.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Bound speech work before expanding PCM16 into floating-point samples.
async fn admit_speech(shared: &Arc<HostShared>, id: &Value) -> Result<ActiveJobGuard, Value> {
    if shared.is_update_held() {
        return Err(coded_error(
            id,
            CODE_ENGINE_RELOADING,
            host_update_message(&shared.product_name),
        ));
    }
    acquire_work_slot(shared).await.ok_or_else(|| {
        json!({
            "id": id,
            "code": CODE_BUSY,
            "error": "The host is busy. Try again shortly.",
            "retry_after_ms": 1000
        })
    })
}

async fn acquire_work_slot(shared: &Arc<HostShared>) -> Option<ActiveJobGuard> {
    if let Ok(permit) = Arc::clone(&shared.work_active_slots).try_acquire_owned() {
        shared.active_jobs.fetch_add(1, Ordering::AcqRel);
        return Some(ActiveJobGuard {
            _permit: permit,
            counter: Arc::clone(shared),
        });
    }

    // Reserve a queue spot.
    let prev = shared.work_queued_count.fetch_add(1, Ordering::AcqRel);
    if prev >= shared.max_queued_jobs {
        shared.work_queued_count.fetch_sub(1, Ordering::AcqRel);
        return None;
    }

    // A disconnected speech or file client drops this future while waiting for a slot.
    struct Queued<'a>(&'a AtomicUsize);
    impl Drop for Queued<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let queued = Queued(&shared.work_queued_count);
    let acquired = tokio::time::timeout(
        shared.work_queue_timeout,
        Arc::clone(&shared.work_active_slots).acquire_owned(),
    )
    .await;
    drop(queued);

    match acquired {
        Ok(Ok(permit)) => {
            shared.active_jobs.fetch_add(1, Ordering::AcqRel);
            Some(ActiveJobGuard {
                _permit: permit,
                counter: Arc::clone(shared),
            })
        }
        _ => None,
    }
}

fn controller_error_reply(id: &Value, err: RemoteError) -> Value {
    match err {
        RemoteError::Request {
            code: Some(code),
            message,
            retry_after_ms: Some(retry),
        } => json!({
            "id": id,
            "code": code,
            "error": message,
            "retry_after_ms": retry,
        }),
        RemoteError::Request {
            code: Some(code),
            message,
            retry_after_ms: None,
        } => coded_error(id, &code, message),
        RemoteError::InvalidInput(msg) => coded_error(id, CODE_BAD_REQUEST, msg),
        RemoteError::NotFound(msg) => coded_error(id, CODE_NOT_FOUND, msg),
        RemoteError::Busy {
            message,
            retry_after_ms,
        } => json!({
            "id": id,
            "code": CODE_BUSY,
            "error": message,
            "retry_after_ms": retry_after_ms,
        }),
        other => plain_error(id, other.to_string()),
    }
}

async fn dispatch_configure_runtime(shared: &HostShared, id: &Value, header: &Value) -> Value {
    let family = header.get("family").and_then(Value::as_str).unwrap_or("");
    let model = header.get("model").and_then(Value::as_str).unwrap_or("");
    let settings = header.get("settings").and_then(Value::as_object);
    if has_other_keys(header, &["id", "op", "family", "model", "settings"])
        || family.is_empty()
        || model.is_empty()
        || settings.is_none()
    {
        return coded_error(id, CODE_BAD_REQUEST, "Invalid runtime request.");
    }
    let changes = settings.unwrap();
    if changes.is_empty() {
        return plain_error(id, "Choose a device or precision supported by the host.");
    }
    for key in changes.keys() {
        if !matches!(
            key.as_str(),
            "device" | "compute_type" | "language" | "transcript_style"
        ) {
            return plain_error(id, "Choose a device or precision supported by the host.");
        }
    }

    // Check family/model match current engine.
    let current_engine = shared.describe_engine();
    if current_engine.get("family").and_then(Value::as_str) != Some(family)
        || current_engine.get("model").and_then(Value::as_str) != Some(model)
    {
        return plain_error(
            id,
            "The host changed engines. Reconnect before changing its runtime.",
        );
    }

    // `a17-no-precision-control`: refuse compute_type changes with exact message!
    if changes.contains_key("compute_type") {
        return plain_error(id, PRECISION_REFUSAL);
    }

    if changes.values().any(|v| !v.is_string()) {
        return plain_error(id, "Choose a runtime setting supported by the host.");
    }
    let Ok(changes) = serde_json::from_value::<Changes>(json!(changes)) else {
        return coded_error(id, CODE_BAD_REQUEST, "Invalid runtime request.");
    };
    let runtime = shared.snapshot().await.runtime;
    for (value, field, message) in [
        (
            &changes.device,
            "devices",
            "That device isn't ready on the host. Check its hardware and installed runtimes.",
        ),
        (
            &changes.language,
            "languages",
            "Choose a language supported by this engine on the host.",
        ),
        (
            &changes.transcript_style,
            "transcript_styles",
            "Choose a transcript style supported by the host model.",
        ),
    ] {
        if let Some(value) = value
            && !runtime[field]
                .as_array()
                .is_some_and(|choices| choices.iter().any(|c| c == value))
        {
            return plain_error(id, message);
        }
    }

    let controller_result = if let Some(ctrl) = &shared.runtime_controller {
        let ctrl = Arc::clone(ctrl);
        let fam = family.to_owned();
        let mdl = model.to_owned();
        let update = changes.clone();
        match tokio::task::spawn_blocking(move || ctrl.configure_runtime(&fam, &mdl, &update)).await
        {
            Ok(Ok(val)) => Some(val),
            Ok(Err(err)) => return controller_error_reply(id, err),
            Err(join_err) => {
                return plain_error(id, format!("Runtime configuration failed: {join_err}"));
            }
        }
    } else {
        None
    };

    {
        let mut rt = shared
            .runtime_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dev) = changes.device {
            rt.selected_device = dev;
        }
        if let Some(lang) = changes.language {
            rt.selected_language = lang;
        }
    }

    if let Some(val) = controller_result
        && val.get("engine").is_some()
    {
        return ok_result(id, val);
    }

    ok_result(
        id,
        json!({
            "engine": shared.describe_engine(),
            "runtime": shared.snapshot().await.runtime,
        }),
    )
}

async fn dispatch_select_model(shared: &HostShared, id: &Value, header: &Value) -> Value {
    let has_device = header.get("device").is_some();
    if has_device {
        if !shared.allow_model_management.load(Ordering::Acquire) {
            return coded_error(
                id,
                CODE_FORBIDDEN,
                "Model management is disabled on the host.",
            );
        }
        let dev = header.get("device").and_then(Value::as_str).unwrap_or("");
        if has_other_keys(header, &["id", "op", "family", "model", "device"])
            || !matches!(dev, "auto" | "cpu" | "cuda")
        {
            return plain_error(id, "Invalid model device request.");
        }
    }

    let Some(family) = header.get("family").and_then(Value::as_str) else {
        return plain_error(id, "Choose a model to switch to");
    };
    let Some(model) = header
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    else {
        return plain_error(id, "Choose a model to switch to");
    };
    let device = header
        .get("device")
        .and_then(Value::as_str)
        .map(str::to_owned);

    if let Some(ctrl) = &shared.runtime_controller {
        let ctrl = Arc::clone(ctrl);
        let fam = family.to_owned();
        let mdl = model.to_owned();
        let dev = device.clone();
        let val = match tokio::task::spawn_blocking(move || {
            ctrl.select_model(&fam, &mdl, dev.as_deref())
        })
        .await
        {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => return controller_error_reply(id, err),
            Err(join_err) => {
                return plain_error(id, format!("Model selection failed: {join_err}"));
            }
        };

        let models = shared.snapshot().await.models;
        let found_label = models
            .iter()
            .find(|m| m.family == family && m.model == model)
            .map(|m| m.label.clone())
            .or_else(|| {
                val.get("engine")
                    .and_then(|e| e.get("label"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| model.to_owned());

        {
            let mut rt = shared
                .runtime_settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rt.family = family.to_owned();
            rt.model = model.to_owned();
            rt.label = found_label;
            if let Some(dev) = device {
                rt.selected_device = dev;
            }
        }

        if val.get("engine").is_some() {
            return ok_result(id, val);
        }
        return ok_result(
            id,
            json!({
                "engine": shared.describe_engine(),
                "models": models,
            }),
        );
    }

    let Some(found) = shared
        .available_models
        .iter()
        .find(|m| m.family == family && m.model == model)
    else {
        return plain_error(id, "That model isn't downloaded on the host.");
    };

    {
        let mut rt = shared
            .runtime_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rt.family = found.family.clone();
        rt.model = found.model.clone();
        rt.label = found.label.clone();
        if let Some(dev) = device {
            rt.selected_device = dev;
        }
    }

    ok_result(
        id,
        json!({
            "engine": shared.describe_engine(),
            "models": shared.available_models,
        }),
    )
}

async fn dispatch_model_management(
    shared: &HostShared,
    id: &Value,
    op: &str,
    header: &Value,
) -> Value {
    if !shared.allow_model_management.load(Ordering::Acquire) {
        return coded_error(
            id,
            CODE_FORBIDDEN,
            "Model management is disabled on the host. Enable it in Settings \u{2192} Remote engine there.",
        );
    }
    let is_catalog = op == "model_catalog";
    let is_install = op == "install_runtime";
    let extra = if is_catalog {
        has_other_keys(header, &["id", "op"])
    } else if is_install {
        has_other_keys(header, &["id", "op", "family", "model", "device"])
    } else {
        has_other_keys(header, &["id", "op", "family", "model"])
    };
    let family = header.get("family").and_then(Value::as_str).unwrap_or("");
    let model = header.get("model").and_then(Value::as_str).unwrap_or("");
    let device = header.get("device").and_then(Value::as_str).unwrap_or("");

    if extra
        || (!is_catalog && (family.is_empty() || model.is_empty()))
        || (is_install && !matches!(device, "auto" | "cpu" | "cuda"))
    {
        return coded_error(id, CODE_BAD_REQUEST, "Invalid model management request.");
    }

    if let Some(ctrl) = &shared.runtime_controller {
        let ctrl = Arc::clone(ctrl);
        let op_owned = op.to_owned();
        let fam = family.to_owned();
        let mdl = model.to_owned();
        let dev = device.to_owned();
        let res = tokio::task::spawn_blocking(move || match op_owned.as_str() {
            "model_catalog" => ctrl.list_models_catalog(),
            "download_model" => ctrl.download_model(&fam, &mdl),
            "install_runtime" => ctrl.install_runtime(&fam, &mdl, &dev),
            _ => Err(RemoteError::InvalidInput(
                "Invalid model management request.".to_owned(),
            )),
        })
        .await;
        return match res {
            Ok(Ok(mut val)) => {
                if is_catalog && val.is_object() {
                    val["engine"] = shared.describe_engine();
                    if val.get("runtime").is_none() {
                        val["runtime"] = shared.snapshot().await.runtime;
                    }
                    val["engine_loading"] = json!(!shared.engine_settled());
                }
                ok_result(id, val)
            }
            Ok(Err(err)) => controller_error_reply(id, err),
            Err(join_err) => plain_error(id, format!("Model management failed: {join_err}")),
        };
    }

    if is_catalog {
        let mut by_family: std::collections::BTreeMap<&str, Vec<Value>> =
            std::collections::BTreeMap::new();
        for m in &shared.available_models {
            by_family.entry(m.family.as_str()).or_default().push(json!({
                "model": m.model,
                "label": m.label,
                "downloaded": true
            }));
        }
        let families: Vec<Value> = if by_family.is_empty() {
            vec![json!({ "family": "parakeet", "models": [] })]
        } else {
            by_family
                .into_iter()
                .map(|(fam, models)| json!({ "family": fam, "models": models }))
                .collect()
        };
        return ok_result(id, json!({ "families": families }));
    }

    ok_result(id, json!({"job": op, "family": family, "model": model}))
}

fn dispatch_records(
    shared: &HostShared,
    id: &Value,
    op: &str,
    header: &Value,
    payload: &[u8],
    device: &PairedDevice,
) -> Value {
    let Some(store) = &shared.record_store else {
        return coded_error(
            id,
            CODE_UNSUPPORTED,
            format!(
                "Update {} on the host to keep records there.",
                shared.product_name
            ),
        );
    };
    let is_write = matches!(op, "records_begin" | "records_put" | "records_commit");
    if is_write && !shared.keep_records.load(Ordering::Acquire) {
        return coded_error(
            id,
            CODE_FORBIDDEN,
            format!(
                "{} isn't keeping records for other computers. Turn on \"Keep records for paired computers\" in Settings \u{2192} Remote engine there.",
                shared.host_name
            ),
        );
    }
    match store.handle(op, header, payload, device) {
        Ok(res) => ok_result(id, res),
        Err(RemoteError::RecordsBusy(msg)) => json!({
            "id": id,
            "code": CODE_BUSY,
            "retry_after_ms": 1000,
            "error": msg,
        }),
        Err(RemoteError::NotFound(msg)) => coded_error(
            id,
            CODE_NOT_FOUND,
            if msg.is_empty() {
                "No such record.".to_owned()
            } else {
                msg
            },
        ),
        Err(RemoteError::InvalidInput(msg)) => coded_error(
            id,
            CODE_BAD_REQUEST,
            if msg.is_empty() {
                "Invalid record request.".to_owned()
            } else {
                msg
            },
        ),
        Err(err) => plain_error(id, err.to_string()),
    }
}

fn dispatch_mcp(
    shared: &HostShared,
    id: &Value,
    op: &str,
    header: &Value,
    device: &PairedDevice,
    conn_id: &str,
) -> Value {
    let Some(mcp) = &shared.mcp_session else {
        return coded_error(
            id,
            CODE_UNSUPPORTED,
            format!(
                "Update {} on the host to manage its MCP server.",
                shared.product_name
            ),
        );
    };
    if !mcp.allowed(&device.id) {
        return coded_error(
            id,
            CODE_FORBIDDEN,
            PeerMcpSessionManager::refusal_message(&shared.host_name),
        );
    }
    let configure = op == "mcp_configure";
    let extra = if configure {
        has_other_keys(header, &["id", "op", "settings"])
    } else {
        has_other_keys(header, &["id", "op"])
    };
    if extra || (configure && !header.get("settings").is_some_and(Value::is_object)) {
        return coded_error(id, CODE_BAD_REQUEST, "Invalid MCP request.");
    }
    match mcp.request(op, header, &device.id, conn_id) {
        Ok(res) => ok_result(id, res),
        Err(err) => coded_error(id, err.code, err.message),
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::client::{RemoteClient, RemoteConnection};
    use ow_engine::backend::FakeSpeechBackend;

    #[tokio::test]
    async fn reload_errors_and_cancellation_only_publish_after_the_last_guard_leaves() {
        let updates = HostEngineUpdates::default();
        let mut changes = updates.changes.subscribe();
        let fail = || -> Result<(), &'static str> {
            let _attempt = updates.begin_reload();
            assert!(updates.loading());
            Err("model failed")
        };

        let switch = updates.begin_reload();
        fail().unwrap_err();
        // A failed model and its rollback belong to the same switch.
        assert!(updates.loading());
        updates.notify();
        assert!(!changes.has_changed().unwrap());

        let rollback = updates.begin_reload();
        let task = tokio::spawn(async move {
            let _rollback = rollback;
            std::future::pending::<()>().await;
        });
        drop(switch);
        assert!(updates.loading());
        assert!(!changes.has_changed().unwrap());
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!updates.loading());
        assert!(changes.has_changed().unwrap());
        let _ = changes.borrow_and_update();
        fail().unwrap_err();
        assert!(!updates.loading());
        assert!(changes.has_changed().unwrap());
    }

    async fn wait_for_queue(shared: &HostShared, count: usize) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while shared.work_queued_count.load(Ordering::Acquire) != count {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("unexpected number of queued speech requests");
    }

    #[tokio::test]
    async fn speech_queue_rejects_before_decode_and_releases_disconnected_waiters() {
        let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
        let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
        cfg.max_active_jobs = 1;
        cfg.max_queued_jobs = 1;
        let backend = Arc::new(FakeSpeechBackend::ready());
        let host = RemoteHostServer::start(cfg, backend.clone()).await.unwrap();
        // A frame in admission already owns the host, before it has a worker slot.
        let request = host.shared.begin_request();
        assert!(host.prepare_update().get("reason").is_some());
        drop(request);
        assert_eq!(host.desktop_update_status()["requests"], 0);
        assert_eq!(
            host.prepare_update_with_local_gate(|_| false)["reason"],
            "RustyWhisper is in use on this computer"
        );
        assert!(!host.update_status().active);
        host.code_pairing()
            .open_with_code("246810".into(), Duration::from_secs(60));
        let paired = RemoteClient::default()
            .pair_with_code("127.0.0.1", host.port(), "246810", "Laptop")
            .await
            .unwrap();
        let token = paired.token.clone();
        let pair = paired.into_client_pairing("127.0.0.1", host.port());
        let connect = || RemoteConnection::connect(&pair, &token, Default::default());
        let waiting = Arc::new(connect().await.unwrap());
        let other = connect().await.unwrap();

        // Keep the only active slot occupied without guessing at worker timings.
        let occupied = acquire_work_slot(&host.shared).await.unwrap();
        let client = waiting.clone();
        let pending =
            tokio::spawn(async move { client.transcribe(&[0.25; 160], None, &[], None).await });
        wait_for_queue(&host.shared, 1).await;
        assert_eq!(host.desktop_update_status()["requests"], 1);
        // An odd byte would fail PCM validation if the host decoded before admission.
        let malformed =
            || other.request("transcribe", json!({}), &[1], Some(Duration::from_secs(3)));
        let refused = malformed().await.unwrap_err();
        assert!(matches!(refused, RemoteError::Request {
            code: Some(code), retry_after_ms: Some(1000), ..
        } if code == "busy"));
        waiting.close();
        wait_for_queue(&host.shared, 0).await;
        assert!(pending.await.unwrap().is_err());

        // Another request can take the vacated queue slot before the active job ends.
        let replacement = other.transcribe(&[0.5; 160], None, &[], None);
        let (result, ()) = tokio::join!(replacement, async {
            wait_for_queue(&host.shared, 1).await;
            drop(occupied);
        });
        result.unwrap();
        assert_eq!(backend.transcribe_calls(), 1);
        let invalid = malformed().await.unwrap_err();
        assert!(
            matches!(invalid, RemoteError::Request { code: Some(code), .. } if code == "bad_request")
        );
        assert_eq!(host.update_status().active_jobs, 0);

        // Stopping sharing also abandons waiters before a worker becomes available.
        let shared = host.shared.clone();
        let occupied = acquire_work_slot(&shared).await.unwrap();
        let (result, ()) = tokio::join!(other.transcribe(&[0.5; 160], None, &[], None), async {
            wait_for_queue(&shared, 1).await;
            host.stop().await;
            wait_for_queue(&shared, 0).await;
        });
        assert!(result.is_err());
        drop(occupied);
        assert_eq!(backend.transcribe_calls(), 1);
    }
}

#[cfg(test)]
mod tailscale_pair_tests {
    use super::*;
    use crate::client::RemoteClient;
    use crate::discovery::{TailscaleCli, TailscalePeerIdentity, TailscaleStatus};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct Owner {
        asked: Notify,
        answer: Notify,
    }

    #[async_trait::async_trait]
    impl TailscaleCli for Owner {
        async fn status(&self) -> TailscaleStatus {
            TailscaleStatus {
                state: "running".into(),
                owner: "user@example.test".into(),
                self_ip: "100.64.0.1".into(),
                ..Default::default()
            }
        }

        async fn whois(&self, address: &str) -> Option<TailscalePeerIdentity> {
            assert_eq!(address, "100.64.0.2");
            self.asked.notify_one();
            self.answer.notified().await;
            Some(TailscalePeerIdentity {
                name: "Office".into(),
                owner: "user@example.test".into(),
                tagged: false,
            })
        }
    }

    // Real TLS, pinned host and registry, with synthetic socket addresses
    // passed only to the test's connection handler. No Tailscale installation.
    #[tokio::test]
    async fn tailscale_pair_verifies_the_device_and_cancels_when_trust_changes() {
        let owner = Arc::new(Owner::default());
        let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
        let acceptor = identity.tls_acceptor().unwrap();
        let addr = "127.0.0.1:0".parse().unwrap();
        let mut cfg = RemoteHostConfig::new(addr, "Studio", identity);
        cfg.tailscale = Some(Arc::new(Tailnet::new(owner.clone())));
        cfg.allow_tailscale_pairing = true;
        let server =
            RemoteHostServer::start(cfg, Arc::new(ow_engine::backend::FakeSpeechBackend::new()))
                .await
                .unwrap();
        let listener = TcpListener::bind(addr).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = server.shared.clone();
        let accept = tokio::spawn(async move {
            for _ in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                let ws = accept_tls_ws(&acceptor, tcp, shared.handshake_timeout)
                    .await
                    .unwrap();
                handle_connection(
                    ws,
                    "100.64.0.2:50300".parse().unwrap(),
                    Some("100.64.0.1:47821".parse().unwrap()),
                    shared.clone(),
                )
                .await;
            }
        });
        let client = RemoteClient::default();
        let try_pair = || {
            client.pair_with_discovered_peer("127.0.0.1", port, "", server.fingerprint().to_owned())
        };
        let (result, ()) = tokio::join!(try_pair(), async {
            tokio::time::timeout(Duration::from_secs(5), owner.asked.notified())
                .await
                .unwrap();
            server.set_tailscale_pairing(false);
            server.set_tailscale_pairing(true);
        });
        assert!(result.is_err());
        assert!(server.registry().list().is_empty());
        owner.answer.notify_one();
        let paired = try_pair().await.unwrap();
        assert_eq!(paired.via, "tailscale");
        assert!(paired.addresses.contains(&"100.64.0.1".to_owned()));
        let saved = server.registry().authenticate(&paired.token).unwrap();
        assert_eq!(saved.id, paired.device_id);
        assert_eq!(saved.name, "Office");
        assert_eq!(saved.via, "tailscale");
        accept.await.unwrap();
        server.stop().await;
    }
}

#[cfg(test)]
mod recording_tests {
    use super::*;

    #[test]
    fn disconnected_claim_expires_at_fifteen_seconds() {
        let mut activity = HostActivity::default();
        activity.clients.insert(
            "socket".into(),
            ConnectedClient {
                device_id: "laptop".into(),
                reports_recording: true,
                recording_id: Some("take".into()),
            },
        );
        let now = Instant::now();
        activity.disconnect("socket", now);
        assert!(activity.reconnecting(now + Duration::from_millis(14_999)));
        assert!(!activity.reconnecting(now + Duration::from_secs(15)));
        assert!(activity.reconnecting.is_empty());
    }
}
