//! `RemoteSpeechBackend` implementing [`ow_engine::backend::SpeechBackend`] over a pinned TLS
//! WebSocket [`RemoteConnection`].
//!
//! Runs its async TLS WebSocket I/O on a dedicated background Tokio worker thread so synchronous
//! [`SpeechBackend`] trait calls (`load_model`, `transcribe`, `unload`) work cleanly from both
//! plain threads and existing Tokio runtimes without nested `block_on` panics.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::thread::{self, JoinHandle};

use ow_core::dictation_language::RemoteLanguages;
use ow_engine::backend::{
    BackendCapabilities, ModelLoadConfig, ProgressCallback, ProgressUpdate, ReadyState,
    RecognitionSupport, RuntimeInfo, SpeechBackend, TranscribeOptions,
};
use ow_engine::{
    ActiveDevice, DevicePreference, EngineError, EngineKind, TARGET_SAMPLE_RATE, Transcript,
    TranscriptSegment,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc as tokio_mpsc;

mod audio;
pub use audio::{AudioMark, RemoteActivity, RemoteTiming};
mod recording;
pub use recording::RemoteRecording;
mod recovery;
mod stream;
use recovery::Recovery;

use crate::RemoteError;
use crate::client::{RemoteConnectOptions, RemoteConnection};
use crate::models::Engine;
use crate::pairing::ClientPairing;
use crate::wire::HostModelInfo;

/// Snapshot of the live remote engine link for status cards and Host/Client UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteLinkStatus {
    /// `"connected"`, `"connecting"`, `"offline"`, or `"unpaired"`.
    pub state: String,
    pub host: String,
    pub address: String,
    pub route: String,
    pub latency_ms: Option<f64>,
    pub beat: u64,
    pub engine_label: String,
    pub device: String,
    #[serde(default)]
    pub compute_type: String,
    #[serde(default)]
    pub gpu_name: String,
    #[serde(default)]
    pub gpu_memory_mib: u64,
    pub detail: String,
}

enum BackendCmd {
    BeginRecording(recording::Begin),
    EndRecording(uuid::Uuid),
    Stream(stream::Request),
    Connect {
        pairing: ClientPairing,
        token: String,
        options: RemoteConnectOptions,
        reply: Option<std_mpsc::Sender<Result<RuntimeInfo, EngineError>>>,
    },
    Transcribe {
        pcm_16k: Vec<f32>,
        options: TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
        reply: std_mpsc::Sender<Result<Transcript, EngineError>>,
    },
    Unload {
        reply: std_mpsc::Sender<Result<(), EngineError>>,
    },
    Shutdown,
}

struct SharedBackendMeta {
    info: RuntimeInfo,
    report: Engine,
    capabilities: BackendCapabilities,
    dictation: RemoteLanguages,
    connection: std::sync::Weak<RemoteConnection>,
    models: Vec<HostModelInfo>,
    host_name: String,
    last_error: String,
    recovery: Recovery,
    recording_id: Option<uuid::Uuid>,
    unload: ow_engine::CancellationSource,
}

impl SharedBackendMeta {
    fn connected(&self) -> bool {
        self.info.state == ReadyState::Ready && self.connection.upgrade().is_some_and(|c| c.alive())
    }
}

/// [`SpeechBackend`] implementation that delegates transcription to a paired OpenWhisper host
/// over a SHA-256 certificate-pinned TLS WebSocket connection.
pub struct RemoteSpeechBackend {
    pairing: Mutex<Option<(ClientPairing, String)>>,
    connect_options: Mutex<RemoteConnectOptions>,
    cmd_tx: Mutex<Option<tokio_mpsc::UnboundedSender<BackendCmd>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    meta: Arc<Mutex<SharedBackendMeta>>,
    generation: Arc<AtomicU64>,
    changes: tokio::sync::watch::Receiver<u64>,
    audio: tokio::sync::watch::Receiver<AudioMark>,
}

/// A single live meeting owns a separate connection. It can reconnect to the
/// same pinned host and model, but never replay a chunk after sending it.
pub struct MeetingConnection {
    speech: RemoteSpeechBackend,
    family: String,
    model: String,
}

fn supports_meeting(family: &str, model: &str) -> bool {
    // Python hosts can also advertise Apple Silicon MLX and Whisper sizes
    // outside the catalog of models installed locally by the Rust app.
    (family == "local_whisper" && ow_core::catalog::find_whisper_model(model).is_some())
        || (family == "parakeet_mlx" && model == "parakeet-v3-mlx")
        || ow_core::catalog::find_speech_model(model)
            .is_some_and(|m| m.backend == family && m.meeting_supported)
}

impl MeetingConnection {
    pub fn open(pairing: ClientPairing, token: String) -> Result<Self, EngineError> {
        Self::open_with_options(pairing, token, RemoteConnectOptions::default())
    }

    pub fn open_with_options(
        pairing: ClientPairing,
        token: String,
        options: RemoteConnectOptions,
    ) -> Result<Self, EngineError> {
        let speech = RemoteSpeechBackend::new(pairing, token);
        speech.set_connect_options(RemoteConnectOptions {
            // Only dictation owns a recording ID. Mark this link untracked so an
            // updater cannot consider the host idle between meeting chunks.
            reports_recording: false,
            ..options
        });
        let info = speech.connect()?;
        let model = info
            .model_key
            .filter(|s| !s.is_empty() && info.state == ReadyState::Ready)
            .ok_or_else(|| {
                EngineError::NotLoaded(
                    "The paired computer has no meeting speech model ready.".into(),
                )
            })?;
        let family = speech.engine_family();
        if !supports_meeting(&family, &model) {
            return Err(EngineError::NotLoaded(
                "The paired computer's speech engine does not support meetings. Choose a meeting model in Remote engine.".into(),
            ));
        }
        Ok(Self {
            speech,
            family,
            model,
        })
    }

    pub fn revoke(&self) {
        self.speech.set_pairing(None);
    }

    pub fn ensure_ready(&self) -> Result<RuntimeInfo, EngineError> {
        let info = if self.speech.connected() {
            self.speech.runtime_info()
        } else {
            self.speech.connect()?
        };
        if info.state != ReadyState::Ready
            || info.model_key.as_ref() != Some(&self.model)
            || self.speech.engine_family() != self.family
        {
            return Err(EngineError::NotLoaded(
                "The host changed its speech model. Restore the model approved for this meeting."
                    .into(),
            ));
        }
        Ok(info)
    }
}

impl SpeechBackend for MeetingConnection {
    fn load_model(&self, _config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        self.ensure_ready()
    }
    fn transcribe(
        &self,
        pcm: &[f32],
        options: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        self.ensure_ready()?;
        self.speech.transcribe(pcm, options, progress)
    }
    fn unload(&self) -> Result<(), EngineError> {
        self.speech.unload()
    }
    fn capabilities(&self) -> BackendCapabilities {
        self.speech.capabilities()
    }
    fn runtime_info(&self) -> RuntimeInfo {
        self.speech.runtime_info()
    }
}

impl RemoteSpeechBackend {
    fn engine_family(&self) -> String {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .report
            .family
            .clone()
    }

    /// Creates a new [`RemoteSpeechBackend`] bound to a saved [`ClientPairing`] and bearer token.
    #[must_use]
    pub fn new(pairing: ClientPairing, token: String) -> Self {
        let backend = Self::unpaired();
        backend.set_pairing(Some((pairing, token)));
        backend
    }

    /// Creates an initially unpaired [`RemoteSpeechBackend`] (pairing can be set later via
    /// [`Self::set_pairing`]).
    #[must_use]
    pub fn unpaired() -> Self {
        let initial_info = RuntimeInfo {
            backend_id: "remote".to_owned(),
            engine: EngineKind::Remote,
            state: ReadyState::Offline,
            model_key: None,
            model_label: None,
            requested_device: DevicePreference::Auto,
            active_device: None,
            device_info: "Remote engine is not connected".to_owned(),
            cpu_fallback_note: None,
            runtime_version: None,
            generation: 0,
        };
        let initial_caps = BackendCapabilities {
            windows: true,
            live_preview: false,
            accepts_files: false,
            native_streaming: false,
            max_window_s: 120.0,
            recognition_support: RecognitionSupport::After,
            languages: vec!["auto".to_owned()],
            split_over_mb: None,
        };
        let meta = Arc::new(Mutex::new(SharedBackendMeta {
            info: initial_info,
            report: Engine::default(),
            capabilities: initial_caps,
            dictation: RemoteLanguages::default(),
            connection: std::sync::Weak::new(),
            models: Vec::new(),
            host_name: String::new(),
            last_error: String::new(),
            recovery: Recovery::default(),
            recording_id: None,
            unload: Default::default(),
        }));
        let generation = Arc::new(AtomicU64::new(0));
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();

        let (update, changes) = tokio::sync::watch::channel(0);
        let (activity, audio) = tokio::sync::watch::channel(AudioMark::default());
        let worker_meta = Arc::clone(&meta);
        let worker_gen = Arc::clone(&generation);
        let handle = thread::Builder::new()
            .name("ow-remote-backend".to_owned())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("build remote backend tokio runtime");
                rt.block_on(run_remote_backend_worker(
                    cmd_rx,
                    worker_meta,
                    worker_gen,
                    update,
                    activity,
                ));
            })
            .expect("spawn ow-remote-backend thread");

        Self {
            pairing: Mutex::new(None),
            connect_options: Mutex::new(RemoteConnectOptions {
                reports_recording: true,
                ..RemoteConnectOptions::default()
            }),
            cmd_tx: Mutex::new(Some(cmd_tx)),
            worker: Mutex::new(Some(handle)),
            meta,
            generation,
            changes,
            audio,
        }
    }

    /// Updates the pairing and token used on the next [`SpeechBackend::load_model`] call.
    pub fn set_pairing(&self, pairing: Option<(ClientPairing, String)>) {
        self.replace_pairing(pairing, "");
    }

    /// The profile still names a host but its credential is unavailable.
    /// Retain its display name only. A previous token must not be retried.
    pub fn set_missing_credential(&self, host_name: &str) {
        self.replace_pairing(None, host_name);
    }

    fn replace_pairing(&self, pairing: Option<(ClientPairing, String)>, missing_host: &str) {
        let mut saved = self
            .pairing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pairing.is_some() && *saved == pairing {
            return;
        }
        if saved.is_some() {
            let _ = self.unload();
        }
        let mut m = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        m.host_name = pairing
            .as_ref()
            .map(|(p, _)| p.host_name.clone())
            .unwrap_or_else(|| missing_host.to_owned());
        m.info.model_key = None;
        m.info.model_label = None;
        m.info.device_info = "Remote engine is not connected".to_owned();
        m.last_error.clear();
        *saved = pairing;
    }

    /// Configures TLS/keepalive connection options.
    pub fn set_connect_options(&self, options: RemoteConnectOptions) {
        *self
            .connect_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = options;
    }

    /// Returns the list of models advertised by the connected host in its `ready` message.
    #[must_use]
    pub fn host_models(&self) -> Vec<HostModelInfo> {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .models
            .clone()
    }

    /// The ready frame is authoritative only for the current connection.
    #[must_use]
    pub fn dictation_languages(&self) -> Option<RemoteLanguages> {
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        meta.connected().then(|| meta.dictation.clone())
    }

    #[must_use]
    pub fn connected(&self) -> bool {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .connected()
    }

    /// Read link state without queuing the UI behind an in-flight transcription.
    #[must_use]
    pub fn link_status(&self) -> RemoteLinkStatus {
        let m = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(conn) = m
            .connection
            .upgrade()
            .filter(|c| m.info.state == ReadyState::Ready && c.alive())
        {
            RemoteLinkStatus {
                state: "connected".to_owned(),
                host: m.host_name.clone(),
                address: conn.where_str().to_owned(),
                route: if conn.via_tailscale() {
                    "Tailscale".to_owned()
                } else {
                    "local network".to_owned()
                },
                latency_ms: conn.latency_ms(),
                beat: conn.beats(),
                engine_label: m.report.label.clone(),
                device: m.report.device.clone(),
                compute_type: m.report.compute_type.clone(),
                gpu_name: m.report.gpu.clone(),
                gpu_memory_mib: m.report.memory_mib,
                detail: String::new(),
            }
        } else {
            RemoteLinkStatus {
                state: "offline".to_owned(),
                host: m.host_name.clone(),
                address: String::new(),
                route: String::new(),
                latency_ms: None,
                beat: 0,
                engine_label: String::new(),
                device: String::new(),
                compute_type: String::new(),
                gpu_name: String::new(),
                gpu_memory_mib: 0,
                detail: m.last_error.clone(),
            }
        }
    }

    /// Refresh the speech session and adopt the host's current engine and language presets.
    pub fn connect(&self) -> Result<RuntimeInfo, EngineError> {
        let saved = self
            .pairing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((pairing, token)) = saved.clone() else {
            let generation_num = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let mut m = self
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let msg = if m.host_name.is_empty() {
                "Pair with a host in Settings \u{2192} Remote engine.".to_owned()
            } else {
                format!(
                    "The pairing token for {} is unavailable. Unlock the credential store and reconnect, or pair again in Settings \u{2192} Remote engine.",
                    m.host_name
                )
            };
            m.info.state = ReadyState::Offline;
            m.info.device_info = msg.clone();
            m.info.generation = generation_num;
            m.last_error = msg.clone();
            return Err(EngineError::NotLoaded(msg));
        };

        let options = self
            .connect_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let (reply_tx, reply_rx) = std_mpsc::channel();
        self.send_cmd(BackendCmd::Connect {
            pairing,
            token,
            options,
            reply: Some(reply_tx),
        })?;
        drop(saved);
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn send_cmd(&self, cmd: BackendCmd) -> Result<(), EngineError> {
        let guard = self
            .cmd_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tx) = guard.as_ref() else {
            return Err(EngineError::WorkerDisconnected);
        };
        tx.send(cmd).map_err(|_| EngineError::WorkerDisconnected)
    }
}

impl Drop for RemoteSpeechBackend {
    fn drop(&mut self) {
        if let Some(tx) = self
            .cmd_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(BackendCmd::Shutdown);
        }
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl SpeechBackend for RemoteSpeechBackend {
    fn open_stream(
        &self,
        generation: u64,
    ) -> Option<Box<dyn ow_engine::native_preview::NativeStream>> {
        self.preview_stream(generation)
    }

    fn load_model(&self, _config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        self.connect()
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        let (reply_tx, reply_rx) = std_mpsc::channel();
        let mut options = options.clone();
        options.cancel = options.cancel.linked(
            &self
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .unload,
        );
        self.send_cmd(BackendCmd::Transcribe {
            pcm_16k: pcm_16k.to_vec(),
            options,
            progress_cb,
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn unload(&self) -> Result<(), EngineError> {
        let (reply_tx, reply_rx) = std_mpsc::channel();
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unload
            .cancel();
        self.send_cmd(BackendCmd::Unload { reply: reply_tx })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capabilities
            .clone()
    }

    fn runtime_info(&self) -> RuntimeInfo {
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut info = meta.info.clone();
        if info.state == ReadyState::Ready && !meta.connected() {
            info.state = ReadyState::Offline;
            info.active_device = None;
            info.device_info =
                "Remote engine disconnected. Reconnect to the paired computer.".into();
        }
        info
    }
}

async fn run_remote_backend_worker(
    mut rx: tokio_mpsc::UnboundedReceiver<BackendCmd>,
    meta: Arc<Mutex<SharedBackendMeta>>,
    generation: Arc<AtomicU64>,
    changes: tokio::sync::watch::Sender<u64>,
    activity: tokio::sync::watch::Sender<AudioMark>,
) {
    let mut connection: Option<Arc<RemoteConnection>> = None;
    let mut recording: Option<recording::Reservation> = None;
    let mut pending = None;
    loop {
        let cmd = match pending.take() {
            Some(cmd) => cmd,
            None => match recovery::next_command(&mut rx, &mut connection, &meta, &changes).await {
                Some(cmd) => cmd,
                None => break,
            },
        };
        match cmd {
            BackendCmd::BeginRecording(begin) => {
                if let Some(old) = recording.take() {
                    old.end(connection.as_ref()).await;
                }
                recording = Some(begin.run(connection.as_ref()).await);
            }
            BackendCmd::EndRecording(id) => {
                if let Some(current) = recording.take_if(|r| r.matches(id)) {
                    current.end(connection.as_ref()).await;
                }
            }
            BackendCmd::Stream(request) => {
                request.dispatch(
                    generation.load(Ordering::Acquire),
                    connection.as_ref(),
                    recording.as_ref(),
                    activity.clone(),
                );
            }
            BackendCmd::Connect {
                pairing,
                token,
                options,
                reply,
            } => {
                if let Some(old) = connection.take() {
                    old.close();
                }
                let generation_num = generation.fetch_add(1, Ordering::AcqRel) + 1;
                let attempt = RemoteConnection::connect(&pairing, &token, options);
                let result = if reply.is_none() {
                    changes.send_modify(|rev| *rev += 1);
                    // Automatic recovery must never block unpair, shutdown, or a manual reload.
                    tokio::select! {
                        biased;
                        cmd = rx.recv() => {
                            let Some(cmd) = cmd else { break; };
                            pending = Some(cmd);
                            meta.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recovery.failed(true);
                            changes.send_modify(|rev| *rev += 1);
                            continue;
                        }
                        result = attempt => result,
                    }
                } else {
                    attempt.await
                };
                // Reclaim the same ID before publishing a replacement as ready.
                let result = match (result, &recording) {
                    (Ok(conn), Some(current)) => current.reclaim(&conn).await.map(|()| conn),
                    (result, _) => result,
                };
                let response = match result {
                    Ok(conn) => {
                        let conn = Arc::new(conn);
                        match adopt_ready(&conn, generation_num, &meta) {
                            Ok(info) => {
                                connection = Some(conn);
                                Ok(info)
                            }
                            Err(err) => {
                                conn.close();
                                Err(err)
                            }
                        }
                    }
                    Err(err) => {
                        let mut m = meta
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        m.info.state = ReadyState::Offline;
                        m.info.active_device = None;
                        m.info.device_info = err.to_string();
                        m.info.generation = generation_num;
                        m.last_error = err.to_string();
                        m.recovery.failed(recovery::transient(&err));
                        Err(map_remote_err(err))
                    }
                };
                changes.send_modify(|rev| *rev += 1);
                if let Some(reply) = reply {
                    let _ = reply.send(response);
                }
            }
            BackendCmd::Transcribe {
                pcm_16k,
                options,
                progress_cb,
                reply,
            } => {
                if options.cancel.is_canceled()
                    || recording.as_ref().is_some_and(|r| !r.allows_audio())
                {
                    let _ = reply.send(Err(EngineError::Canceled));
                    continue;
                }
                let Some(conn) = connection.as_ref().filter(|c| c.alive()) else {
                    let _ = reply.send(Err(EngineError::NotLoaded(
                        "Remote engine is not connected".to_owned(),
                    )));
                    continue;
                };

                if let Some(cb) = &progress_cb {
                    cb(ProgressUpdate {
                        message: "Transcribing on remote host...".to_owned(),
                        fraction: Some(0.0),
                        transcribing: true,
                        split: None,
                    });
                }

                let fields = RemoteConnection::transcription_fields(
                    options.language.as_deref(),
                    &options.phrases,
                );
                let cancel = recording.as_ref().map(|r| r.link(&options.cancel));
                let res = audio::send(
                    conn,
                    &activity,
                    "transcribe",
                    fields,
                    &pcm_16k,
                    cancel.as_ref().unwrap_or(&options.cancel),
                )
                .await;

                if options.cancel.is_canceled() {
                    let _ = reply.send(Err(EngineError::Canceled));
                    continue;
                }

                match res {
                    Ok(val) => {
                        let text = val
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let mut segments = Vec::new();
                        if let Some(arr) = val.get("segments").and_then(Value::as_array) {
                            for seg in arr {
                                let st = seg.get("start").and_then(Value::as_f64);
                                let en = seg.get("end").and_then(Value::as_f64);
                                if let (Some(start_s), Some(end_s)) = (st, en)
                                    && start_s.is_finite()
                                    && end_s.is_finite()
                                    && start_s >= 0.0
                                    && end_s >= start_s
                                {
                                    segments.push(TranscriptSegment {
                                        text: seg
                                            .get("text")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_owned(),
                                        start_s,
                                        end_s,
                                    });
                                }
                            }
                        }
                        if let Some(cb) = &progress_cb {
                            cb(ProgressUpdate {
                                message: "Transcribing on remote host...".to_owned(),
                                fraction: Some(1.0),
                                transcribing: false,
                                split: None,
                            });
                        }
                        let _ = reply.send(Ok(Transcript {
                            text,
                            words: Vec::new(),
                            segments,
                            audio_processed_s: pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE),
                        }));
                    }
                    Err(err) => {
                        let reloading = matches!(&err, RemoteError::Request { code: Some(code), .. }
                            if code == crate::wire::CODE_ENGINE_RELOADING);
                        if reloading || matches!(err, RemoteError::ConnectionLost { .. }) {
                            if let Some(conn) = connection.take() {
                                conn.close();
                            }
                            recovery::disconnected(&meta, err.to_string());
                            changes.send_modify(|rev| *rev += 1);
                        }
                        let failure = if reloading {
                            EngineError::RemoteReloading(err.to_string())
                        } else {
                            map_remote_err(err)
                        };
                        let _ = reply.send(Err(failure));
                    }
                }
            }
            BackendCmd::Unload { reply } => {
                if let Some(current) = recording.take() {
                    current.end(connection.as_ref()).await;
                }
                if let Some(old) = connection.take() {
                    old.close();
                }
                let generation_num = generation.fetch_add(1, Ordering::AcqRel) + 1;
                {
                    let mut m = meta
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    m.info.state = ReadyState::Offline;
                    m.info.active_device = None;
                    m.info.device_info = "Remote engine is not connected".to_owned();
                    m.info.generation = generation_num;
                    m.models.clear();
                    m.unload = Default::default();
                    m.connection = std::sync::Weak::new();
                    m.recovery = Recovery::default();
                }
                changes.send_modify(|rev| *rev += 1);
                let _ = reply.send(Ok(()));
            }
            BackendCmd::Shutdown => {
                if let Some(current) = recording.take() {
                    current.end(connection.as_ref()).await;
                }
                if let Some(old) = connection.take() {
                    old.close();
                }
                break;
            }
        }
    }
}

fn active_device(name: &str) -> Option<ActiveDevice> {
    match name {
        "cpu" => Some(ActiveDevice::Cpu),
        "cuda" => Some(ActiveDevice::Cuda { index: 0 }),
        "vulkan" => Some(ActiveDevice::Vulkan { index: 0 }),
        "metal" | "mps" => Some(ActiveDevice::Metal),
        _ => None,
    }
}

fn adopt_ready(
    conn: &Arc<RemoteConnection>,
    generation: u64,
    meta: &Arc<Mutex<SharedBackendMeta>>,
) -> Result<RuntimeInfo, EngineError> {
    let ready = conn.ready();
    let host_name = conn.host_name.clone();
    let engine = &ready["engine"];
    let report = Engine::from_report(engine, &ready["runtime"]);

    let models: Vec<HostModelInfo> = ready
        .get("models")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default();

    let advertised: Option<Vec<String>> = ready
        .get("runtime")
        .and_then(|r| r.get("languages"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        });
    let languages = advertised
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["auto".to_owned()]);

    let hints = ready
        .get("capabilities")
        .and_then(|c| c.get("recognition_hints"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if !report.available {
        let status = engine
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("its speech engine is not loaded");
        let err_msg = format!("{host_name}: {status}");
        let mut m = meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        m.host_name = host_name;
        m.models = models;
        m.last_error = err_msg.clone();
        m.recovery.failed(true);
        m.info.state = ReadyState::Offline;
        m.info.active_device = None;
        m.info.device_info = err_msg.clone();
        m.info.generation = generation;
        return Err(EngineError::NotLoaded(err_msg));
    }

    let label = if report.label.is_empty() {
        "Remote engine"
    } else {
        &report.label
    };
    let mut device_info = if host_name.is_empty() {
        label.to_owned()
    } else {
        format!("{label} on {host_name}")
    };
    for detail in [&report.device, &report.compute_type] {
        if !detail.is_empty() {
            device_info.push_str(" | ");
            device_info.push_str(detail);
        }
    }

    let info = RuntimeInfo {
        backend_id: "remote".to_owned(),
        engine: EngineKind::Remote,
        state: ReadyState::Ready,
        model_key: Some(report.model.clone()),
        model_label: Some(report.label.clone()),
        requested_device: DevicePreference::Auto,
        active_device: active_device(&report.device),
        device_info,
        cpu_fallback_note: None,
        runtime_version: Some(format!("remote-protocol-{}", crate::wire::PROTOCOL_VERSION)),
        generation,
    };

    let mut m = meta
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    m.host_name = host_name;
    m.models = models;
    m.last_error.clear();
    m.recovery = Recovery::default();
    m.info = info.clone();
    m.connection = Arc::downgrade(conn);
    m.dictation = RemoteLanguages {
        family: ready
            .pointer("/runtime/family")
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())
            .unwrap_or(&report.family)
            .to_owned(),
        languages: advertised,
        selected: ready
            .pointer("/runtime/selected/language")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    };
    m.report = report;
    m.capabilities = BackendCapabilities {
        windows: true,
        live_preview: info
            .model_key
            .as_deref()
            .and_then(ow_core::catalog::find_speech_model)
            .map_or(
                matches!(
                    m.report.family.as_str(),
                    "parakeet"
                        | "parakeet_unified"
                        | "parakeet_mlx"
                        | "nemotron"
                        | "cohere_transcribe"
                        | "local_whisper"
                ),
                |m| m.preview,
            ),
        accepts_files: false,
        native_streaming: engine
            .get("streaming")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_window_s: 120.0,
        recognition_support: if hints {
            RecognitionSupport::Model
        } else {
            RecognitionSupport::After
        },
        languages,
        split_over_mb: None,
    };

    Ok(info)
}

fn map_remote_err(err: RemoteError) -> EngineError {
    match err {
        RemoteError::Canceled => EngineError::Canceled,
        RemoteError::Busy { message, .. } => EngineError::Busy(message),
        RemoteError::Request {
            code: Some(ref c),
            ref message,
            ..
        } if c == "busy" || c == "engine_reloading" => EngineError::Busy(message.clone()),
        other => EngineError::Inference(other.to_string()),
    }
}

#[cfg(test)]
mod pairing_tests {
    use super::*;

    #[test]
    fn meeting_host_must_offer_a_compatible_family_and_model() {
        assert!(supports_meeting("local_whisper", "tiny"));
        assert!(supports_meeting("parakeet", "parakeet-v3"));
        assert!(supports_meeting("parakeet_mlx", "parakeet-v3-mlx"));
        assert!(!supports_meeting("parakeet", "parakeet-v3-mlx"));
        assert!(!supports_meeting("local_whisper", "parakeet-v3"));
        assert!(!supports_meeting("parakeet", "unknown"));
        let unsupported = ow_core::catalog::SPEECH_MODELS
            .iter()
            .find(|m| !m.meeting_supported)
            .unwrap();
        assert!(!supports_meeting(unsupported.backend, unsupported.key));
    }

    #[test]
    fn refreshing_a_saved_host_replaces_its_token_and_drops_it_when_locked_or_forgotten() {
        let pairing = crate::load_client_pairing(&serde_json::json!({
            "remote_engine_client":{"host":"studio.local", "fingerprint":"A".repeat(64)}
        }))
        .unwrap();
        let speech = RemoteSpeechBackend::new(pairing.clone(), "old".into());
        speech.set_pairing(Some((pairing.clone(), "replacement".into())));
        assert!(
            speech
                .pairing
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(_, token)| token == "replacement")
        );
        speech.set_missing_credential(&pairing.host_name);
        assert!(speech.pairing.lock().unwrap().is_none());
        assert!(speech.connect().is_err());
        assert!(speech.link_status().detail.contains("studio.local"));
        speech.set_pairing(None);
        assert!(!speech.runtime_info().device_info.contains("studio.local"));
        assert!(speech.connect().is_err());
        assert!(speech.link_status().detail.starts_with("Pair with a host"));
    }
}
