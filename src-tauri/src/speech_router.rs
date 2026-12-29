//! Switchable [`SpeechBackend`] router dynamically dispatching between:
//! - Local in-process backend (`ParakeetBackend` or injected test fake)
//! - Remote paired host backend (`ow_remote::RemoteSpeechBackend`)
//! - Cloud OpenAI-compatible HTTP backend (`ow_engine::cloud::OpenAiCompatibleBackend`)

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ow_engine::backend::{
    BackendCapabilities, ModelLoadConfig, ProgressCallback, RuntimeInfo, SpeechBackend,
    TranscribeOptions,
};
use ow_engine::cloud::{
    CloudEndpointConfig, CloudTransport, HttpRequest, HttpResponse, OpenAiCompatibleBackend,
};
use ow_engine::{CancellationToken, EngineError, Transcript};
use ow_remote::RemoteSpeechBackend;
use ow_remote::pairing::ClientPairing;

/// Active speech backend route selected by settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSpeechRoute {
    Local,
    Remote,
    Cloud,
}

impl ActiveSpeechRoute {
    #[must_use]
    pub fn from_backend_setting(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "remote" => Self::Remote,
            "api" | "openai" | "openai_api" | "cloud" => Self::Cloud,
            _ => Self::Local,
        }
    }
}

/// Blocking [`CloudTransport`] backed by `reqwest::blocking::Client` (rustls).
pub struct ReqwestCloudTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestCloudTransport {
    pub fn new() -> Result<Self, EngineError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .map_err(|e| {
                EngineError::Inference(format!("failed to initialize HTTP client: {e}"))
            })?;
        Ok(Self { client })
    }
}

impl CloudTransport for ReqwestCloudTransport {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError> {
        if cancel.is_canceled() {
            return Err(EngineError::Canceled);
        }
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|e| EngineError::InvalidInput(format!("invalid HTTP method: {e}")))?;
        let mut builder = self
            .client
            .request(method, &request.url)
            .timeout(Duration::from_secs_f64(request.timeout_s.max(5.0)))
            .body(request.body.clone());
        for (k, v) in &request.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let resp = builder.send().map_err(|e| {
            EngineError::Inference(format!("cloud transcription request failed: {e}"))
        })?;
        if cancel.is_canceled() {
            return Err(EngineError::Canceled);
        }
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let body = resp
            .bytes()
            .map_err(|e| {
                EngineError::Inference(format!("failed reading cloud response body: {e}"))
            })?
            .to_vec();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// Thread-safe switchable [`SpeechBackend`] wrapper owned by `AppController` and shared with
/// `SpeechScheduler` and `MeetingAsrWorker`.
pub struct SwitchableSpeechBackend {
    local: Arc<dyn SpeechBackend>,
    remote: Arc<RemoteSpeechBackend>,
    cloud: RwLock<Option<Arc<dyn SpeechBackend>>>,
    route: RwLock<ActiveSpeechRoute>,
    route_generation: AtomicU64,
}

impl SwitchableSpeechBackend {
    #[must_use]
    pub fn new(local: Arc<dyn SpeechBackend>) -> Self {
        let remote = Arc::new(RemoteSpeechBackend::unpaired());
        Self {
            local,
            remote,
            cloud: RwLock::new(None),
            route: RwLock::new(ActiveSpeechRoute::Local),
            route_generation: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn local_backend(&self) -> Arc<dyn SpeechBackend> {
        Arc::clone(&self.local)
    }

    #[must_use]
    pub fn preview_backend(&self) -> Option<Arc<dyn SpeechBackend>> {
        match self.active_route() {
            ActiveSpeechRoute::Local => Some(self.local_backend()),
            ActiveSpeechRoute::Remote => Some(self.remote_backend()),
            ActiveSpeechRoute::Cloud => None,
        }
    }

    #[must_use]
    pub fn remote_backend(&self) -> Arc<RemoteSpeechBackend> {
        Arc::clone(&self.remote)
    }

    #[must_use]
    pub fn active_route(&self) -> ActiveSpeechRoute {
        *self
            .route
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Invalidate pending local results even if the user switches back.
    pub fn route_generation(&self) -> u64 {
        self.route_generation.load(Ordering::Acquire)
    }

    pub fn set_route(&self, route: ActiveSpeechRoute) {
        let previous = {
            let mut current = self
                .route
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *current == route {
                return;
            }
            self.route_generation.fetch_add(1, Ordering::Release);
            std::mem::replace(&mut *current, route)
        };
        if previous == ActiveSpeechRoute::Remote && !self.remote.connected() {
            let _ = self.remote.unload();
        }
    }

    /// Update the remote pairing and bearer token used when `ActiveSpeechRoute::Remote` is active.
    pub fn configure_remote_pairing(&self, pairing: ClientPairing, token: String) {
        self.remote.set_pairing(Some((pairing, token)));
    }

    /// Forget the bearer token too. A selected remote route must stay offline
    /// until the user pairs again or deliberately chooses another engine.
    pub fn clear_remote_pairing(&self) {
        self.remote.set_pairing(None);
    }

    /// Configure (or replace) the cloud OpenAI-compatible speech backend.
    pub fn configure_cloud(&self, config: CloudEndpointConfig) -> Result<(), EngineError> {
        let transport = ReqwestCloudTransport::new()?;
        let backend: Arc<dyn SpeechBackend> =
            Arc::new(OpenAiCompatibleBackend::new(transport, config));
        *self
            .cloud
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(backend);
        Ok(())
    }

    /// Inject a custom cloud backend (used in deterministic unit/E2E tests).
    pub fn set_cloud_backend(&self, backend: Option<Arc<dyn SpeechBackend>>) {
        *self
            .cloud
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = backend;
    }

    fn resolve_active(&self) -> Result<Arc<dyn SpeechBackend>, EngineError> {
        match self.active_route() {
            ActiveSpeechRoute::Local => Ok(Arc::clone(&self.local)),
            ActiveSpeechRoute::Remote => Ok(Arc::clone(&self.remote) as Arc<dyn SpeechBackend>),
            ActiveSpeechRoute::Cloud => self
                .cloud
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .ok_or_else(|| EngineError::NotLoaded("Cloud speech is unavailable".into())),
        }
    }
}

impl SpeechBackend for SwitchableSpeechBackend {
    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        self.resolve_active()?.load_model(config)
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        self.resolve_active()?
            .transcribe(pcm_16k, options, progress_cb)
    }

    fn preview(
        &self,
        pcm: &[f32],
        options: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        match self.active_route() {
            ActiveSpeechRoute::Local => self.local.preview(pcm, options, progress),
            ActiveSpeechRoute::Remote => self.remote.preview(pcm, options, progress),
            ActiveSpeechRoute::Cloud => Err(EngineError::Canceled),
        }
    }

    fn unload(&self) -> Result<(), EngineError> {
        self.resolve_active()?.unload()
    }

    fn capabilities(&self) -> BackendCapabilities {
        let mut caps = self
            .resolve_active()
            .map_or_else(|_| self.local.capabilities(), |b| b.capabilities());
        if self.active_route() == ActiveSpeechRoute::Cloud {
            caps.live_preview = false;
            caps.native_streaming = false;
        }
        caps
    }

    fn runtime_info(&self) -> RuntimeInfo {
        match self.resolve_active() {
            Ok(backend) => backend.runtime_info(),
            Err(err) => RuntimeInfo {
                backend_id: "api".into(),
                engine: ow_engine::EngineKind::Cloud,
                state: ow_engine::backend::ReadyState::NeedsKey,
                model_key: None,
                model_label: None,
                active_device: None,
                device_info: err.to_string(),
                runtime_version: None,
                cpu_fallback_note: None,
                requested_device: ow_engine::DevicePreference::Auto,
                generation: 0,
            },
        }
    }
}
