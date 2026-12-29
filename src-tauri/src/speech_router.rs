//! Switchable [`SpeechBackend`] router dynamically dispatching between:
//! - Local native worker (`ParakeetBackend` or injected test fake)
//! - Remote paired host backend (`ow_remote::RemoteSpeechBackend`)
//! - Cloud OpenAI-compatible HTTP backend (`ow_engine::cloud::OpenAiCompatibleBackend`)

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use ow_engine::backend::{
    BackendCapabilities, ModelLoadConfig, ProgressCallback, RuntimeInfo, SpeechBackend,
    TranscribeOptions,
};
use ow_engine::cloud::{CloudEndpointConfig, DeferredCloudTransport, OpenAiCompatibleBackend};
use ow_engine::{EngineError, Transcript};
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

/// Thread-safe switchable [`SpeechBackend`] wrapper owned by `AppController` and shared with
/// `SpeechScheduler` and `MeetingAsrWorker`.
pub struct SwitchableSpeechBackend {
    local: Arc<dyn SpeechBackend>,
    settings: Option<Arc<RwLock<ow_core::AppSettings>>>,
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
            settings: None,
        }
    }

    pub fn with_settings(mut self, settings: Arc<RwLock<ow_core::AppSettings>>) -> Self {
        self.settings = Some(settings);
        self
    }

    fn gate_silence(&self, backend: &Arc<dyn SpeechBackend>) -> bool {
        if !Arc::ptr_eq(backend, &self.local) {
            return false;
        }
        let Some(key) = backend.runtime_info().model_key else {
            return false;
        };
        if key.starts_with("custom-")
            && let Some(settings) = self.settings.as_ref()
            && let Some(model) = ow_core::custom_speech::find(
                &settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                &key,
            )
        {
            return model.vad_gate.unwrap_or(model.backend == "qwen_asr");
        }
        ow_core::catalog::find_speech_model(&key).is_some_and(|m| m.backend == "qwen_asr")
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

    /// Create an independent backend from one snapshot of the approved endpoint.
    pub(crate) fn cloud_backend(
        ep: &ow_core::speech_endpoints::SpeechEndpoint,
        model: String,
        api_key: Option<String>,
        clean_transcript: bool,
    ) -> Arc<dyn SpeechBackend> {
        let transport = DeferredCloudTransport::default();
        let protocol = ow_engine::cloud::CloudSpeechProtocol::for_destination(&ep.id, &model);
        let config = CloudEndpointConfig {
            name: ep.name.clone(),
            base_url: ep
                .base_url
                .clone()
                .unwrap_or_else(|| ow_engine::cloud::DEFAULT_OPENAI_BASE_URL.into()),
            response_format: ow_engine::cloud::response_format_for_endpoint(ep.is_openai(), &model),
            api_key,
            model,
            timeout_s: ep.timeout_s() as f64,
            auto_language: ep.auto_language.clone(),
            clean_transcript,
        };
        Arc::new(
            OpenAiCompatibleBackend::new(transport, config)
                .with_protocol(protocol)
                .with_optional_key(ep.configurable && ep.api_key_env.is_empty()),
        )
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
        let backend = self.resolve_active()?;
        if self.gate_silence(&backend) && !ow_audio::vad::contains_speech(pcm_16k) {
            options.cancel.check()?;
            return Ok(Transcript::default());
        }
        backend.transcribe(pcm_16k, options, progress_cb)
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
