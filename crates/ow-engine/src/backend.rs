//! Speech recognition backend trait, deterministic [`FakeSpeechBackend`], and in-process
//! [`ParakeetBackend`] running serialized FFI inference on a dedicated speech worker thread.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::native_preview::{NativeStream, StreamUpdate, supports_native};
use crate::runtime::{NemoRecognizer, validate_runtime_dir};
use crate::{
    ActiveDevice, CancellationToken, DevicePreference, EngineError, EngineKind, TARGET_SAMPLE_RATE,
    Transcript, audible, join_texts,
};

/// Maximum samples decoded in a single Parakeet window (30 seconds at 16 kHz).
pub const MAX_WINDOW_SAMPLES: usize = 30 * TARGET_SAMPLE_RATE as usize;

/// Minimum window search boundary (24 seconds at 16 kHz) matching `services/local_asr/audio.py`.
pub const MIN_WINDOW_SAMPLES: usize = 24 * TARGET_SAMPLE_RATE as usize;

/// Energy block size (100 ms at 16 kHz) used when searching for the quietest split boundary.
pub const SPLIT_BLOCK_SAMPLES: usize = (TARGET_SAMPLE_RATE / 10) as usize;

/// Supported Parakeet language preset codes matching `services/local_asr/languages.py` (`A14-35`).
pub const PARAKEET_LANGUAGES: &[&str] = &["en", "ru", "es", "fr", "pt", "auto"];

/// Display labels for local ASR language codes (`services/local_asr/languages.py::LANGUAGE_LABELS`).
pub const LANGUAGE_LABELS: &[(&str, &str)] = &[
    ("en", "English"),
    ("ru", "Russian"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("pt", "Portuguese"),
    ("zh", "Mandarin"),
    ("de", "German"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("ar", "Arabic"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("vi", "Vietnamese"),
    ("el", "Greek"),
    ("auto", "Auto"),
];

/// Returns the supported language preset codes for `backend` (`services/local_asr/languages.py`).
///
/// Whisper offers languages per model, and remote hosts advertise their own list.
#[must_use]
pub fn language_choices(backend: &str) -> &'static [&'static str] {
    match backend {
        "parakeet_mlx" => &["auto"],
        "local_whisper" => &[],
        _ => ow_core::catalog::SPEECH_MODELS
            .iter()
            .find(|model| model.backend == backend)
            .map_or(&[], |model| model.language_codes),
    }
}

/// Resolves a stored language preference against `backend`'s allowed language choices
/// (`services/local_asr/languages.py::selected_language`).
#[must_use]
pub fn selected_language(backend: &str, stored: Option<&str>) -> &'static str {
    let choices = language_choices(backend);
    if let Some(code) = stored
        && let Some(&matched) = choices.iter().find(|&&c| c == code)
    {
        return matched;
    }
    if choices == ["en"] { "en" } else { "auto" }
}

/// Returns the human-readable label for a language preset code, if known.
#[must_use]
pub fn language_label(code: &str) -> Option<&'static str> {
    LANGUAGE_LABELS
        .iter()
        .find(|&&(k, _)| k == code)
        .map(|&(_, v)| v)
}

/// How vocabulary hints are applied by a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecognitionSupport {
    /// Vocabulary phrases are applied to the transcript after inference (Parakeet).
    After,
    /// Vocabulary phrases are sent to the model itself (cloud/OpenAI backends).
    Model,
}

/// Feature capabilities reported by a [`SpeechBackend`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendCapabilities {
    pub windows: bool,
    pub live_preview: bool,
    pub accepts_files: bool,
    pub native_streaming: bool,
    pub max_window_s: f64,
    pub recognition_support: RecognitionSupport,
    pub languages: Vec<String>,
    pub split_over_mb: Option<f64>,
}

/// High-level readiness state of a speech backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadyState {
    Ready,
    Loading,
    Warming,
    ModelMissing,
    RuntimeMissing,
    NeedsKey,
    Offline,
    Failed,
}

/// Snapshot of a backend's loaded runtime, device, readiness, and fallback state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub backend_id: String,
    pub engine: EngineKind,
    pub state: ReadyState,
    pub model_key: Option<String>,
    pub model_label: Option<String>,
    pub requested_device: DevicePreference,
    pub active_device: Option<ActiveDevice>,
    /// Human-readable status readout (e.g. `"Parakeet TDT 0.6B v3 | cuda"` or error message).
    pub device_info: String,
    /// Non-empty when `DevicePreference::Auto` fell back from GPU to CPU.
    pub cpu_fallback_note: Option<String>,
    pub runtime_version: Option<String>,
    pub generation: u64,
}

/// Configuration passed to [`SpeechBackend::load_model`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelLoadConfig {
    pub engine: EngineKind,
    pub runtime_dir: PathBuf,
    pub model_path: PathBuf,
    pub model_key: String,
    pub model_label: String,
    pub requested_device: DevicePreference,
    pub gpu_index: i32,
    pub default_language: String,
    /// Leave out filler words, on models that offer it.
    pub clean_transcript: bool,
}

impl Default for ModelLoadConfig {
    fn default() -> Self {
        Self {
            engine: EngineKind::ParakeetTdt,
            runtime_dir: PathBuf::new(),
            model_path: PathBuf::new(),
            model_key: "parakeet-v3".to_owned(),
            model_label: "Parakeet TDT 0.6B v3".to_owned(),
            requested_device: DevicePreference::Auto,
            gpu_index: 0,
            default_language: "auto".to_owned(),
            clean_transcript: true,
        }
    }
}

/// Per-request transcription options.
#[derive(Debug, Clone, Default)]
pub struct TranscribeOptions {
    /// Language code (e.g. `"en"`). `None` or empty uses backend default; `"auto"` auto-detects.
    pub language: Option<String>,
    /// Optional vocabulary hint phrases (used by backends with [`RecognitionSupport::Model`]).
    pub phrases: Vec<String>,
    /// Cooperative cancellation token checked between windows/steps.
    pub cancel: CancellationToken,
}

/// A backend actually splitting the decoded audio for its upload limit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitProgress {
    /// PCM16 WAV size in MiB before splitting or adding any overlap.
    pub size_mb: f64,
    /// Unknown until the backend has located the chunk boundaries.
    pub chunks: Option<usize>,
}

/// Progress notification emitted during a transcription job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressUpdate {
    pub message: String,
    pub fraction: Option<f32>,
    pub transcribing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitProgress>,
}

/// Thread-safe progress callback type passed to [`SpeechBackend::transcribe`].
pub type ProgressCallback = Arc<dyn Fn(ProgressUpdate) + Send + Sync>;

/// Unified speech recognition backend abstraction.
pub trait SpeechBackend: Send + Sync {
    /// Loads a model/runtime configuration and returns the updated [`RuntimeInfo`].
    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError>;

    /// Update subsequent utterances without replacing the model or its streams.
    fn set_defaults(
        &self,
        _generation: u64,
        _language: Option<&str>,
        _clean: Option<bool>,
    ) -> Result<(), EngineError> {
        Err(EngineError::InvalidInput(
            "This backend cannot change its defaults.".into(),
        ))
    }

    /// Transcribes mono 16 kHz float32 PCM samples in `[-1.0, 1.0]`.
    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError>;

    /// A preview is best effort. Check the same backend instance that will
    /// receive the samples, even if a route changed while the job was queued.
    fn preview(
        &self,
        pcm: &[f32],
        options: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        if !self.capabilities().live_preview {
            return Err(EngineError::Canceled);
        }
        self.transcribe(pcm, options, progress)
    }

    /// Start a recording-specific stream if this model supports native preview.
    fn open_stream(&self, _generation: u64) -> Option<Box<dyn NativeStream>> {
        None
    }

    /// Releases the loaded model resources (never unloading `NeMo-Speech.cpp` DLLs).
    fn unload(&self) -> Result<(), EngineError>;

    /// Returns static/current capabilities of this backend.
    fn capabilities(&self) -> BackendCapabilities;

    /// Returns a thread-safe snapshot of current runtime/device readiness.
    fn runtime_info(&self) -> RuntimeInfo;
}

/// Finds a low-energy split offset in `samples` matching `services/local_asr/audio.py::split_point`
/// (`A14-42` / `A14-43`).
///
/// If `samples.len() < MAX_WINDOW_SAMPLES`, returns `samples.len()`. Otherwise evaluates the
/// mean-square energy of each 100 ms (`1600`-sample) block in `[24 s, 30 s)` and cuts at the end
/// of the quietest block: `MIN_WINDOW_SAMPLES + (quietest + 1) * SPLIT_BLOCK_SAMPLES`.
#[must_use]
pub fn split_window_point(samples: &[f32]) -> usize {
    if samples.len() < MAX_WINDOW_SAMPLES {
        return samples.len();
    }
    let blocks = (MAX_WINDOW_SAMPLES - MIN_WINDOW_SAMPLES) / SPLIT_BLOCK_SAMPLES;
    let mut quietest = 0usize;
    let mut lowest = f32::INFINITY;

    for b in 0..blocks {
        let start = MIN_WINDOW_SAMPLES + b * SPLIT_BLOCK_SAMPLES;
        let slice = &samples[start..start + SPLIT_BLOCK_SAMPLES];
        let mut sum = 0.0_f64;
        for &s in slice {
            let sq = s * s;
            sum += f64::from(sq);
        }
        let energy = (sum / (SPLIT_BLOCK_SAMPLES as f64)) as f32;
        if b == 0 || (!lowest.is_nan() && (energy.is_nan() || energy < lowest)) {
            quietest = b;
            lowest = energy;
        }
    }

    MIN_WINDOW_SAMPLES + (quietest + 1) * SPLIT_BLOCK_SAMPLES
}

// ---------------------------------------------------------------------------
// LocalDecoder seam & ParakeetBackend (dedicated serialized speech worker)
// ---------------------------------------------------------------------------

/// Single-threaded decoder handle owned exclusively by the `"ow-speech"` worker thread.
pub trait LocalDecoder {
    fn set_clean_transcript(&mut self, _clean: bool) -> Result<(), EngineError> {
        Err(EngineError::InvalidInput(
            "This model does not support transcript styles.".into(),
        ))
    }

    fn transcribe(
        &mut self,
        samples_16k: &[f32],
        language: Option<&str>,
    ) -> Result<Transcript, EngineError>;

    /// NeMo has independent decoder handles. Buffered transcribe.cpp
    /// uses one session for both offline and live work.
    fn independent_streams(&self) -> bool {
        false
    }

    fn stream(
        &mut self,
        _id: u64,
        _peer_language: Option<&str>,
        _pcm: &[f32],
        _begin: bool,
        _finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        Err(EngineError::Inference(
            "Native preview is unavailable for this decoder".into(),
        ))
    }

    fn reset_stream(&mut self, _id: u64) {}

    fn runtime_version(&self) -> String;
}

/// Parameters passed to a [`DecoderFactory`] on the dedicated speech worker thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecoderLaunchParams {
    pub engine: EngineKind,
    pub runtime_dir: PathBuf,
    pub model_path: PathBuf,
    pub device: ActiveDevice,
    /// The user named a GPU, so an integrated one will do.
    pub gpu_required: bool,
    pub clean_transcript: bool,
}

/// Factory invoked on the dedicated `"ow-speech"` worker thread to create a [`LocalDecoder`].
pub type DecoderFactory =
    Arc<dyn Fn(&DecoderLaunchParams) -> Result<Box<dyn LocalDecoder>, EngineError> + Send + Sync>;

struct NemoDecoderAdapter {
    recognizer: NemoRecognizer,
    nemotron: bool,
}

impl LocalDecoder for NemoDecoderAdapter {
    fn transcribe(
        &mut self,
        samples_16k: &[f32],
        language: Option<&str>,
    ) -> Result<Transcript, EngineError> {
        // The pinned Nemotron model has zh-CN and zh-TW prompts but no bare zh.
        let language = match language {
            Some("zh") if self.nemotron => Some("zh-CN"),
            other => other,
        };
        self.recognizer
            .transcribe(samples_16k, TARGET_SAMPLE_RATE as i32, language)
    }

    fn independent_streams(&self) -> bool {
        self.nemotron
    }

    fn stream(
        &mut self,
        id: u64,
        peer_language: Option<&str>,
        pcm: &[f32],
        begin: bool,
        finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        if !self.nemotron {
            return Err(EngineError::Canceled);
        }
        let language = peer_language.map(|code| if code == "zh" { "zh-CN" } else { code });
        self.recognizer.stream(id, language, pcm, begin, finish)
    }

    fn reset_stream(&mut self, id: u64) {
        self.recognizer.reset_stream(id);
    }

    fn runtime_version(&self) -> String {
        self.recognizer.runtime_version()
    }
}

pub(crate) fn default_nemo_factory() -> DecoderFactory {
    Arc::new(|params: &DecoderLaunchParams| {
        if params.engine == EngineKind::TranscribeCpp {
            return Ok(Box::new(crate::runtime::transcribe::Decoder::new(params)?));
        }
        let recognizer = NemoRecognizer::new(
            &params.runtime_dir,
            &params.model_path,
            params.device.nemo_gpu_index(),
        )?;
        Ok(Box::new(NemoDecoderAdapter {
            recognizer,
            nemotron: params.engine == EngineKind::Nemotron,
        }))
    })
}

/// Generates 1 second (`16_000` samples) of deterministic quiet non-silent audio (`peak ~ 0.01`,
/// well above [`crate::SILENCE_PEAK`]) used for Parakeet warm-up decodes (`A14-46`).
#[must_use]
pub fn warmup_noise_samples() -> Vec<f32> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut out = Vec::with_capacity(TARGET_SAMPLE_RATE as usize);
    for _ in 0..TARGET_SAMPLE_RATE {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let centered = ((state >> 48) as i32 - 32_768) as f32 / 32_768.0;
        out.push(centered * 0.01);
    }
    out
}

/// The proxy never owns a native pointer. Reset is posted asynchronously
/// and is ignored if a newer recording already took over the session.
struct WorkerStream {
    tx: mpsc::Sender<WorkerCommand>,
    id: u64,
    generation: u64,
    started: bool,
}

impl NativeStream for WorkerStream {
    fn push(&mut self, samples: Vec<f32>, finish: bool) -> Result<StreamUpdate, EngineError> {
        self.submit(samples, finish, None)
    }

    fn push_for_peer(
        &mut self,
        samples: Vec<f32>,
        finish: bool,
        language: &str,
    ) -> Result<StreamUpdate, EngineError> {
        self.submit(samples, finish, Some(language.to_owned()))
    }
}

impl WorkerStream {
    fn submit(
        &mut self,
        samples: Vec<f32>,
        finish: bool,
        peer_language: Option<String>,
    ) -> Result<StreamUpdate, EngineError> {
        let (reply, result) = mpsc::channel();
        self.tx
            .send(WorkerCommand::Stream {
                id: self.id,
                generation: self.generation,
                begin: !self.started,
                peer_language,
                finish,
                samples,
                reply,
            })
            .map_err(|_| EngineError::WorkerDisconnected)?;
        self.started = true;
        result.recv().map_err(|_| EngineError::WorkerDisconnected)?
    }
}

impl Drop for WorkerStream {
    fn drop(&mut self) {
        if self.started {
            let _ = self.tx.send(WorkerCommand::CancelStream(self.id));
        }
    }
}

enum WorkerCommand {
    Stream {
        id: u64,
        peer_language: Option<String>,
        generation: u64,
        begin: bool,
        finish: bool,
        samples: Vec<f32>,
        reply: mpsc::Sender<Result<StreamUpdate, EngineError>>,
    },
    CancelStream(u64),
    SetDefaults {
        generation: u64,
        language: Option<String>,
        clean: Option<bool>,
        reply: mpsc::Sender<Result<(), EngineError>>,
    },
    Load {
        config: ModelLoadConfig,
        reply: mpsc::Sender<Result<RuntimeInfo, EngineError>>,
    },
    Transcribe {
        pcm_16k: Vec<f32>,
        options: TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
        reply: mpsc::Sender<Result<Transcript, EngineError>>,
    },
    Warmup {
        expected_generation: u64,
        reply: mpsc::Sender<Result<bool, EngineError>>,
    },
    Unload {
        reply: mpsc::Sender<Result<(), EngineError>>,
    },
    Shutdown,
}

struct WorkerState {
    streams: HashSet<u64>,
    decoder: Option<Box<dyn LocalDecoder>>,
    default_language: String,
    generation: u64,
}

impl WorkerState {
    fn close_stream(&mut self, id: u64) {
        if self.streams.remove(&id)
            && let Some(decoder) = self.decoder.as_mut()
        {
            decoder.reset_stream(id);
        }
    }

    fn close_all(&mut self) {
        if let Some(decoder) = self.decoder.as_mut() {
            for id in self.streams.drain() {
                decoder.reset_stream(id);
            }
        }
    }

    fn interrupt_exclusive_stream(&mut self) {
        if self
            .decoder
            .as_ref()
            .is_some_and(|d| !d.independent_streams())
        {
            self.close_all();
        }
    }

    fn stream_audio(
        &mut self,
        id: u64,
        peer_language: Option<&str>,
        generation: u64,
        begin: bool,
        finish: bool,
        samples: &[f32],
    ) -> Result<StreamUpdate, EngineError> {
        if self.generation != generation || (!begin && !self.streams.contains(&id)) {
            // A durable decode, a reload or a new recording interrupted this
            // stream. Never silently restart it halfway through the audio.
            return Err(EngineError::Canceled);
        }
        if begin {
            self.interrupt_exclusive_stream();
            self.streams.insert(id);
        }
        let result = self
            .decoder
            .as_mut()
            .ok_or(EngineError::Canceled)
            .and_then(|decoder| decoder.stream(id, peer_language, samples, begin, finish));
        if finish || result.is_err() {
            self.close_stream(id);
        }
        result
    }
}

/// In-process Parakeet speech backend executing all `NeMo-Speech.cpp` recognizer FFI calls
/// serially on a single dedicated `"ow-speech"` worker thread.
///
/// Implements automatic GPU-to-CPU fallback when `requested_device == DevicePreference::Auto`
/// (`docs/port/differences.md` `a14-auto-device-fallback`), while refusing explicit GPU requests
/// on CPU-only runtime builds (`a14-runtime-folder-checked`).
pub struct ParakeetBackend {
    tx: Mutex<Option<mpsc::Sender<WorkerCommand>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    info: Arc<Mutex<RuntimeInfo>>,
}

struct WorkerConfig {
    factory: DecoderFactory,
    validate_runtime_folder: bool,
    warm_after_load: bool,
}

impl ParakeetBackend {
    /// Each loaded model owns a fresh native process. The executable must
    /// dispatch native_worker::run_if_requested before initializing the app.
    #[must_use]
    pub fn isolated(executable: PathBuf) -> Self {
        Self::with_worker_executable(move || Ok(executable.clone()))
    }

    /// Resolve the path on the speech thread. A missing executable should
    /// leave the rest of the app (including paired and cloud speech) usable.
    #[must_use]
    pub fn isolated_current_exe() -> Self {
        Self::with_worker_executable(std::env::current_exe)
    }

    fn with_worker_executable(
        resolve: impl Fn() -> std::io::Result<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        Self::start_worker(WorkerConfig {
            factory: Arc::new(move |params| crate::native_worker::launch(&resolve()?, params)),
            validate_runtime_folder: true,
            warm_after_load: true,
        })
    }

    /// Creates a production [`ParakeetBackend`] backed by dynamically loaded `NeMo-Speech.cpp`.
    ///
    /// Spawns the dedicated `"ow-speech"` worker thread immediately.
    #[must_use]
    pub fn new() -> Self {
        Self::start_worker(WorkerConfig {
            factory: default_nemo_factory(),
            validate_runtime_folder: true,
            warm_after_load: true,
        })
    }

    /// Creates a [`ParakeetBackend`] with an injected [`DecoderFactory`] for deterministic tests.
    ///
    /// When `validate_runtime_folder` is `true`, [`validate_runtime_dir`] runs before invoking
    /// `factory`; set to `false` in unit tests that do not create stub runtime directories on disk.
    #[must_use]
    pub fn with_factory(factory: DecoderFactory, validate_runtime_folder: bool) -> Self {
        Self::start_worker(WorkerConfig {
            factory,
            validate_runtime_folder,
            warm_after_load: false,
        })
    }

    fn start_worker(config: WorkerConfig) -> Self {
        let initial_info = RuntimeInfo {
            backend_id: "parakeet".to_owned(),
            engine: EngineKind::ParakeetTdt,
            state: ReadyState::Offline,
            model_key: None,
            model_label: None,
            requested_device: DevicePreference::Auto,
            active_device: None,
            device_info: "No speech model is loaded".to_owned(),
            cpu_fallback_note: None,
            runtime_version: None,
            generation: 0,
        };
        let info = Arc::new(Mutex::new(initial_info));
        let worker_info = Arc::clone(&info);

        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        let handle = thread::Builder::new()
            .name("ow-speech".to_owned())
            .spawn(move || {
                run_parakeet_worker(rx, config, worker_info);
            })
            .expect("spawn ow-speech worker thread");

        Self {
            tx: Mutex::new(Some(tx)),
            worker: Mutex::new(Some(handle)),
            info,
        }
    }

    /// Performs a non-fatal warm-up decode of 1 s quiet non-silent audio (`A14-46`).
    ///
    /// Returns `Ok(true)` if the warm-up decode executed, or `Ok(false)` if skipped because the
    /// backend is unloaded or superseded by a reload/unload. A decode error during warm-up is
    /// logged and treated as non-fatal, leaving the loaded engine ready.
    pub fn warmup(&self) -> Result<bool, EngineError> {
        let expected_generation = self.runtime_info().generation;
        if expected_generation == 0 || self.runtime_info().state != ReadyState::Ready {
            return Ok(false);
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send_command(WorkerCommand::Warmup {
            expected_generation,
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn send_command(&self, cmd: WorkerCommand) -> Result<(), EngineError> {
        let guard = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tx) = guard.as_ref() else {
            return Err(EngineError::WorkerDisconnected);
        };
        tx.send(cmd).map_err(|_| EngineError::WorkerDisconnected)
    }
}

impl Default for ParakeetBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ParakeetBackend {
    fn drop(&mut self) {
        if let Some(tx) = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(WorkerCommand::Shutdown);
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

impl SpeechBackend for ParakeetBackend {
    fn set_defaults(
        &self,
        generation: u64,
        language: Option<&str>,
        clean: Option<bool>,
    ) -> Result<(), EngineError> {
        let (reply, rx) = mpsc::channel();
        self.send_command(WorkerCommand::SetDefaults {
            generation,
            language: language.map(str::to_owned),
            clean,
            reply,
        })?;
        rx.recv().map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send_command(WorkerCommand::Load {
            config,
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send_command(WorkerCommand::Transcribe {
            pcm_16k: pcm_16k.to_vec(),
            options: options.clone(),
            progress_cb,
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn open_stream(&self, generation: u64) -> Option<Box<dyn NativeStream>> {
        static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);
        let info = self.runtime_info();
        if info.generation != generation || !supports_native(&info) {
            return None;
        }
        let tx = self
            .tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        Some(Box::new(WorkerStream {
            tx,
            id: NEXT_STREAM.fetch_add(1, Ordering::Relaxed),
            generation,
            started: false,
        }))
    }

    fn unload(&self) -> Result<(), EngineError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send_command(WorkerCommand::Unload { reply: reply_tx })?;
        reply_rx
            .recv()
            .map_err(|_| EngineError::WorkerDisconnected)?
    }

    fn capabilities(&self) -> BackendCapabilities {
        let info = self.runtime_info();
        let model = info
            .model_key
            .as_deref()
            .and_then(ow_core::catalog::find_speech_model);
        BackendCapabilities {
            windows: true,
            live_preview: model.is_none_or(|m| m.preview),
            accepts_files: false,
            native_streaming: supports_native(&info),
            max_window_s: 30.0,
            recognition_support: RecognitionSupport::After,
            languages: model
                .map_or(PARAKEET_LANGUAGES, |m| m.language_codes)
                .iter()
                .map(|&s| s.to_owned())
                .collect(),
            split_over_mb: None,
        }
    }

    fn runtime_info(&self) -> RuntimeInfo {
        self.info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn run_parakeet_worker(
    rx: mpsc::Receiver<WorkerCommand>,
    worker: WorkerConfig,
    shared_info: Arc<Mutex<RuntimeInfo>>,
) {
    let mut state = WorkerState {
        streams: HashSet::new(),
        decoder: None,
        default_language: "auto".to_owned(),
        generation: 0,
    };

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCommand::Stream {
                id,
                peer_language,
                generation,
                begin,
                finish,
                samples,
                reply,
            } => {
                let result = state.stream_audio(
                    id,
                    peer_language.as_deref(),
                    generation,
                    begin,
                    finish,
                    &samples,
                );
                let _ = reply.send(result);
            }
            WorkerCommand::CancelStream(id) => {
                state.close_stream(id);
            }
            WorkerCommand::SetDefaults {
                generation,
                language,
                clean,
                reply,
            } => {
                // Keep updates on the decoder thread. A late command must
                // never change the defaults of a replacement model.
                let result = (|| {
                    if state.generation != generation || !state.streams.is_empty() {
                        return Err(EngineError::Busy(
                            "The speech engine is busy or has changed.".into(),
                        ));
                    }
                    let decoder = state.decoder.as_mut().ok_or_else(|| {
                        EngineError::NotLoaded("No speech model is loaded.".into())
                    })?;
                    if let Some(clean) = clean {
                        decoder.set_clean_transcript(clean)?;
                    }
                    if let Some(language) = language {
                        state.default_language = language;
                    }
                    Ok(())
                })();
                let _ = reply.send(result);
            }
            WorkerCommand::Load { config, reply } => {
                state.close_all();
                let res = handle_worker_load(&mut state, &worker, config, &shared_info);
                let _ = reply.send(res);
            }
            WorkerCommand::Transcribe {
                pcm_16k,
                options,
                progress_cb,
                reply,
            } => {
                state.interrupt_exclusive_stream();
                let res = handle_worker_transcribe(
                    &mut state,
                    &pcm_16k,
                    &options,
                    progress_cb.as_ref(),
                    &shared_info,
                );
                let _ = reply.send(res);
            }
            WorkerCommand::Warmup {
                expected_generation,
                reply,
            } => {
                let warmed = state.streams.is_empty()
                    && handle_worker_warmup(&mut state, expected_generation);
                let _ = reply.send(Ok(warmed));
            }
            WorkerCommand::Unload { reply } => {
                // Drop decoder strictly on the worker thread.
                state.close_all();
                state.decoder = None;
                state.generation += 1;
                {
                    let mut info = shared_info
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    info.state = ReadyState::Offline;
                    info.active_device = None;
                    info.cpu_fallback_note = None;
                    info.device_info = "No speech model is loaded".to_owned();
                    info.generation = state.generation;
                }
                let _ = reply.send(Ok(()));
            }
            WorkerCommand::Shutdown => {
                // Destroy any loaded recognizer on the worker thread before exiting.
                state.close_all();
                state.decoder = None;
                break;
            }
        }
    }
}

fn handle_worker_warmup(state: &mut WorkerState, expected_generation: u64) -> bool {
    if state.generation != expected_generation {
        info!("Parakeet warmup stopped by a reload or cancel");
        return false;
    }
    let Some(decoder) = state.decoder.as_mut() else {
        return false;
    };
    let samples = warmup_noise_samples();
    let started = std::time::Instant::now();
    match decoder.transcribe(&samples, Some(state.default_language.as_str())) {
        Ok(_) => {
            info!(
                "Speech decoder warmed up in {} ms",
                started.elapsed().as_millis()
            );
            true
        }
        Err(err) => {
            warn!("Speech decoder warmup failed (non-fatal): {err}");
            false
        }
    }
}

fn handle_worker_load(
    state: &mut WorkerState,
    worker: &WorkerConfig,
    config: ModelLoadConfig,
    shared_info: &Arc<Mutex<RuntimeInfo>>,
) -> Result<RuntimeInfo, EngineError> {
    let validate_runtime_folder = worker.validate_runtime_folder;
    // Release any previous recognizer first on this thread.
    state.decoder = None;
    state.generation += 1;
    let generation = state.generation;

    let initial_device = if validate_runtime_folder && config.engine == EngineKind::TranscribeCpp {
        match config.requested_device {
            DevicePreference::Cpu => ActiveDevice::Cpu,
            // This engine reaches every GPU, NVIDIA's included, through Vulkan.
            _ => ActiveDevice::Vulkan { index: 0 },
        }
    } else if validate_runtime_folder {
        match validate_runtime_dir(
            &config.runtime_dir,
            &config.model_label,
            config.requested_device,
            config.gpu_index,
        ) {
            Ok(validated) => validated.effective_device,
            Err(err) => {
                let msg = err.to_string();
                update_failed_info(
                    shared_info,
                    &config,
                    ReadyState::RuntimeMissing,
                    msg,
                    generation,
                );
                return Err(err);
            }
        }
    } else {
        match config.requested_device {
            DevicePreference::Cpu => ActiveDevice::Cpu,
            DevicePreference::Auto | DevicePreference::Cuda => ActiveDevice::Cuda {
                index: config.gpu_index.max(0),
            },
            DevicePreference::Vulkan => ActiveDevice::Vulkan {
                index: config.gpu_index.max(0),
            },
            DevicePreference::Metal => ActiveDevice::Metal,
        }
    };

    let mut device = initial_device;
    let mut cpu_fallback_note: Option<String> = None;

    let decoder = loop {
        let launch = DecoderLaunchParams {
            engine: config.engine,
            runtime_dir: config.runtime_dir.clone(),
            model_path: config.model_path.clone(),
            device,
            gpu_required: config.requested_device.is_explicit_gpu(),
            clean_transcript: config.clean_transcript,
        };
        match (worker.factory)(&launch) {
            Ok(dec) => break dec,
            Err(err) => {
                // `differences.md` a14-auto-device-fallback:
                // On Auto, retry on CPU when GPU initialization fails and report the reason.
                // An explicitly requested GPU surfaces its load error directly.
                let can_fallback = config.requested_device == DevicePreference::Auto
                    && device.is_gpu()
                    && !matches!(
                        err,
                        EngineError::ModelMissing(_) | EngineError::RuntimeMissing(_)
                    );
                if can_fallback {
                    let reason = err.to_string();
                    warn!(
                        "{} cannot use this GPU; loading on the CPU: {reason}",
                        config.model_label
                    );
                    cpu_fallback_note =
                        Some(format!("{} is using the CPU. {reason}", config.model_label));
                    device = ActiveDevice::Cpu;
                    continue;
                }

                let ready_state = match &err {
                    EngineError::RuntimeMissing(_) => ReadyState::RuntimeMissing,
                    EngineError::ModelMissing(_) => ReadyState::ModelMissing,
                    _ => ReadyState::Failed,
                };
                update_failed_info(
                    shared_info,
                    &config,
                    ready_state,
                    err.to_string(),
                    generation,
                );
                return Err(err);
            }
        }
    };

    let version = decoder.runtime_version();
    state.default_language = match config.engine {
        EngineKind::ParakeetTdt => {
            selected_language("parakeet", Some(config.default_language.as_str())).to_owned()
        }
        EngineKind::Nemotron => {
            selected_language("nemotron", Some(&config.default_language)).to_owned()
        }
        _ => config.default_language.clone(),
    };
    state.decoder = Some(decoder);

    if worker.warm_after_load
        && let Some(model) = ow_core::catalog::find_speech_model(&config.model_key)
        && matches!(
            model.backend,
            "parakeet" | "parakeet_unified" | "nemotron" | "cohere_transcribe"
        )
    {
        shared_info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state = ReadyState::Warming;
        handle_worker_warmup(state, generation);
        if model.native_stream_preview
            && let Some(decoder) = state.decoder.as_mut()
        {
            // Like Python's _warmup_native_stream, pay lazy initialization
            // before the microphone starts. Never publish or retain its text.
            let silence = vec![0.; TARGET_SAMPLE_RATE as usize / 2];
            let started = std::time::Instant::now();
            let result = decoder.stream(0, None, &silence, true, true);
            decoder.reset_stream(0);
            match result {
                Ok(_) => info!(
                    "Native preview warmed up in {} ms",
                    started.elapsed().as_millis()
                ),
                Err(err) => warn!("Native preview warmup failed (non-fatal): {err}"),
            }
        }
    }

    let device_info = format!("{} | {}", config.model_label, device.label());
    info!(
        "Loaded speech model '{}' on {} (generation {})",
        config.model_key,
        device.label(),
        generation
    );

    let info = RuntimeInfo {
        backend_id: "parakeet".to_owned(),
        engine: config.engine,
        state: ReadyState::Ready,
        model_key: Some(config.model_key),
        model_label: Some(config.model_label),
        requested_device: config.requested_device,
        active_device: Some(device),
        device_info,
        cpu_fallback_note,
        runtime_version: if version.is_empty() {
            None
        } else {
            Some(version)
        },
        generation,
    };

    *shared_info
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = info.clone();
    Ok(info)
}

fn update_failed_info(
    shared_info: &Arc<Mutex<RuntimeInfo>>,
    config: &ModelLoadConfig,
    ready_state: ReadyState,
    message: String,
    generation: u64,
) {
    let mut info = shared_info
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    info.engine = config.engine;
    info.state = ready_state;
    info.model_key = Some(config.model_key.clone());
    info.model_label = Some(config.model_label.clone());
    info.requested_device = config.requested_device;
    info.active_device = None;
    info.device_info = message;
    info.cpu_fallback_note = None;
    info.generation = generation;
}

fn handle_worker_transcribe(
    state: &mut WorkerState,
    pcm_16k: &[f32],
    options: &TranscribeOptions,
    progress_cb: Option<&ProgressCallback>,
    shared_info: &Arc<Mutex<RuntimeInfo>>,
) -> Result<Transcript, EngineError> {
    options.cancel.check()?;
    let Some(decoder) = state.decoder.as_mut() else {
        let message = shared_info
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .device_info
            .clone();
        return Err(EngineError::NotLoaded(if message.is_empty() {
            "No speech model is loaded".to_owned()
        } else {
            message
        }));
    };

    let effective_lang = match options.language.as_deref() {
        Some(lang) if !lang.is_empty() => Some(lang),
        _ => Some(state.default_language.as_str()),
    };

    let total_samples = pcm_16k.len();
    let mut start = 0usize;
    let mut texts = Vec::new();
    let mut all_words = Vec::new();
    let mut all_segments = Vec::new();

    if let Some(cb) = progress_cb {
        cb(ProgressUpdate {
            message: "Transcribing audio...".to_owned(),
            fraction: Some(0.0),
            transcribing: true,
            split: None,
        });
    }

    while start < total_samples {
        options.cancel.check()?;
        let len = split_window_point(&pcm_16k[start..]);
        let end = start + len;
        let window = &pcm_16k[start..end];

        if audible(window) {
            let mut piece = decoder.transcribe(window, effective_lang)?;
            options.cancel.check()?;
            let shift_s = start as f64 / f64::from(TARGET_SAMPLE_RATE);
            texts.push(std::mem::take(&mut piece.text));
            for mut word in piece.words {
                word.start_s += shift_s;
                word.end_s += shift_s;
                all_words.push(word);
            }
            for mut seg in piece.segments {
                seg.start_s += shift_s;
                seg.end_s += shift_s;
                all_segments.push(seg);
            }
        }

        start = end;
        if let Some(cb) = progress_cb {
            let fraction = if total_samples == 0 {
                1.0
            } else {
                start as f32 / total_samples as f32
            };
            cb(ProgressUpdate {
                message: "Transcribing audio...".to_owned(),
                fraction: Some(fraction),
                transcribing: true,
                split: None,
            });
        }
    }

    if let Some(cb) = progress_cb {
        cb(ProgressUpdate {
            message: "Transcription complete".to_owned(),
            fraction: Some(1.0),
            transcribing: false,
            split: None,
        });
    }

    Ok(Transcript {
        text: join_texts(&texts),
        words: all_words,
        segments: all_segments,
        audio_processed_s: total_samples as f64 / f64::from(TARGET_SAMPLE_RATE),
    })
}

// ---------------------------------------------------------------------------
// FakeSpeechBackend (deterministic testing)
// ---------------------------------------------------------------------------

type FakeResponder =
    Arc<dyn Fn(&[f32], &TranscribeOptions) -> Result<Transcript, EngineError> + Send + Sync>;

struct FakeInner {
    info: RuntimeInfo,
    loaded: bool,
    latency: Duration,
    progress_steps: usize,
    fail_gpu_init_with: Option<String>,
    scripted: VecDeque<Result<Transcript, EngineError>>,
    responder: Option<FakeResponder>,
    load_calls: usize,
    transcribe_calls: usize,
    unload_calls: usize,
    last_language: Option<String>,
    default_language: Option<String>,
    clean_transcript: bool,
}

/// Deterministic [`SpeechBackend`] implementation for unit & integration tests.
///
/// Supports configurable latency, progress callbacks, GPU-init-failure -> Auto CPU fallback
/// simulation, cooperative cancellation, and scripted responses.
pub struct FakeSpeechBackend {
    inner: Mutex<FakeInner>,
    generation: AtomicU64,
}

impl FakeSpeechBackend {
    /// Creates an unloaded [`FakeSpeechBackend`] with zero latency and default responses.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FakeInner {
                info: RuntimeInfo {
                    backend_id: "fake".to_owned(),
                    engine: EngineKind::ParakeetTdt,
                    state: ReadyState::Offline,
                    model_key: None,
                    model_label: None,
                    requested_device: DevicePreference::Auto,
                    active_device: None,
                    device_info: "Fake backend is not loaded".to_owned(),
                    cpu_fallback_note: None,
                    runtime_version: Some("fake-0.1.0".to_owned()),
                    generation: 0,
                },
                loaded: false,
                latency: Duration::ZERO,
                progress_steps: 2,
                fail_gpu_init_with: None,
                scripted: VecDeque::new(),
                responder: None,
                load_calls: 0,
                transcribe_calls: 0,
                unload_calls: 0,
                last_language: None,
                default_language: None,
                clean_transcript: true,
            }),
            generation: AtomicU64::new(0),
        }
    }

    /// Creates a [`FakeSpeechBackend`] already loaded on CPU and ready for transcription.
    #[must_use]
    pub fn ready() -> Self {
        let backend = Self::new();
        let _ = backend.load_model(ModelLoadConfig {
            requested_device: DevicePreference::Cpu,
            ..ModelLoadConfig::default()
        });
        backend
    }

    /// Configures artificial per-transcription latency (checked cooperatively for cancellation).
    pub fn set_latency(&self, latency: Duration) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .latency = latency;
    }

    /// Configures how many progress updates are emitted during each `transcribe` call.
    pub fn set_progress_steps(&self, steps: usize) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress_steps = steps;
    }

    /// Simulates GPU initialization failure during `load_model`.
    ///
    /// When `requested_device == DevicePreference::Auto`, `load_model` falls back to CPU and
    /// sets `cpu_fallback_note`. When an explicit GPU is requested, `load_model` fails.
    pub fn set_fail_gpu_init(&self, reason: Option<impl Into<String>>) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_gpu_init_with = reason.map(Into::into);
    }

    /// Enqueues a deterministic result returned by the next `transcribe` call.
    pub fn push_response(&self, response: Result<Transcript, EngineError>) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .scripted
            .push_back(response);
    }

    /// Installs a custom responder closure used when the scripted queue is empty.
    pub fn set_responder<F>(&self, responder: F)
    where
        F: Fn(&[f32], &TranscribeOptions) -> Result<Transcript, EngineError>
            + Send
            + Sync
            + 'static,
    {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .responder = Some(Arc::new(responder));
    }

    #[must_use]
    pub fn load_calls(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .load_calls
    }

    #[must_use]
    pub fn transcribe_calls(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transcribe_calls
    }

    #[must_use]
    pub fn unload_calls(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unload_calls
    }

    #[must_use]
    pub fn clean_transcript(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clean_transcript
    }

    #[must_use]
    pub fn last_language(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_language
            .clone()
    }
}

impl Default for FakeSpeechBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechBackend for FakeSpeechBackend {
    fn set_defaults(
        &self,
        generation: u64,
        language: Option<&str>,
        clean: Option<bool>,
    ) -> Result<(), EngineError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !inner.loaded || inner.info.generation != generation {
            return Err(EngineError::Busy("The speech engine has changed.".into()));
        }
        if let Some(language) = language {
            inner.default_language = Some(language.to_owned());
        }
        if let Some(clean) = clean {
            inner.clean_transcript = clean;
        }
        Ok(())
    }

    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.load_calls += 1;
        inner.default_language = None;
        inner.clean_transcript = config.clean_transcript;

        let wants_gpu = config.requested_device != DevicePreference::Cpu;
        let mut active_device = match config.requested_device {
            DevicePreference::Cpu => ActiveDevice::Cpu,
            DevicePreference::Auto | DevicePreference::Cuda => ActiveDevice::Cuda {
                index: config.gpu_index.max(0),
            },
            DevicePreference::Vulkan => ActiveDevice::Vulkan {
                index: config.gpu_index.max(0),
            },
            DevicePreference::Metal => ActiveDevice::Metal,
        };
        let mut cpu_fallback_note = None;

        if wants_gpu && let Some(reason) = inner.fail_gpu_init_with.clone() {
            if config.requested_device == DevicePreference::Auto {
                active_device = ActiveDevice::Cpu;
                cpu_fallback_note = Some(format!("Parakeet is using the CPU. {reason}"));
            } else {
                inner.loaded = false;
                inner.info = RuntimeInfo {
                    backend_id: "fake".to_owned(),
                    engine: config.engine,
                    state: ReadyState::Failed,
                    model_key: Some(config.model_key),
                    model_label: Some(config.model_label),
                    requested_device: config.requested_device,
                    active_device: None,
                    device_info: reason.clone(),
                    cpu_fallback_note: None,
                    runtime_version: Some("fake-0.1.0".to_owned()),
                    generation,
                };
                return Err(EngineError::Inference(reason));
            }
        }

        inner.loaded = true;
        inner.info = RuntimeInfo {
            backend_id: "fake".to_owned(),
            engine: config.engine,
            state: ReadyState::Ready,
            model_key: Some(config.model_key),
            model_label: Some(config.model_label.clone()),
            requested_device: config.requested_device,
            active_device: Some(active_device),
            device_info: format!("{} | {}", config.model_label, active_device.label()),
            cpu_fallback_note,
            runtime_version: Some("fake-0.1.0".to_owned()),
            generation,
        };
        Ok(inner.info.clone())
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress_cb: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        options.cancel.check()?;
        let (latency, progress_steps, responder) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !inner.loaded {
                return Err(EngineError::NotLoaded(inner.info.device_info.clone()));
            }
            inner.transcribe_calls += 1;
            inner.last_language = options
                .language
                .clone()
                .or_else(|| inner.default_language.clone());
            (inner.latency, inner.progress_steps, inner.responder.clone())
        };

        let steps = progress_steps.max(1);
        let slice_delay = if latency.is_zero() {
            Duration::ZERO
        } else {
            latency / (steps as u32)
        };

        for step in 0..steps {
            options.cancel.check()?;
            if let Some(cb) = &progress_cb {
                cb(ProgressUpdate {
                    message: format!("Transcribing step {}/{}", step + 1, steps),
                    fraction: Some(step as f32 / steps as f32),
                    transcribing: true,
                    split: None,
                });
            }
            if !slice_delay.is_zero() {
                sleep_cancellable(slice_delay, &options.cancel)?;
            }
        }
        options.cancel.check()?;

        if let Some(cb) = &progress_cb {
            cb(ProgressUpdate {
                message: "Transcription complete".to_owned(),
                fraction: Some(1.0),
                transcribing: false,
                split: None,
            });
        }

        let scripted = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .scripted
            .pop_front();
        if let Some(result) = scripted {
            return result;
        }
        if let Some(func) = responder {
            return func(pcm_16k, options);
        }

        let duration_s = pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);
        let text = if audible(pcm_16k) {
            format!("fake transcript ({} samples)", pcm_16k.len())
        } else {
            String::new()
        };
        Ok(Transcript {
            segments: crate::segments_from_words(&text, &[], duration_s),
            text,
            words: Vec::new(),
            audio_processed_s: duration_s,
        })
    }

    fn unload(&self) -> Result<(), EngineError> {
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.unload_calls += 1;
        inner.loaded = false;
        inner.info.state = ReadyState::Offline;
        inner.info.active_device = None;
        inner.info.cpu_fallback_note = None;
        inner.info.device_info = "Fake backend is not loaded".to_owned();
        inner.info.generation = generation;
        Ok(())
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            windows: true,
            live_preview: true,
            accepts_files: false,
            native_streaming: false,
            max_window_s: 30.0,
            recognition_support: RecognitionSupport::After,
            languages: vec!["auto".to_owned(), "en".to_owned()],
            split_over_mb: None,
        }
    }

    fn runtime_info(&self) -> RuntimeInfo {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .info
            .clone()
    }
}

fn sleep_cancellable(duration: Duration, cancel: &CancellationToken) -> Result<(), EngineError> {
    const SLICE: Duration = Duration::from_millis(5);
    let mut remaining = duration;
    while !remaining.is_zero() {
        cancel.check()?;
        let step = remaining.min(SLICE);
        thread::sleep(step);
        remaining = remaining.saturating_sub(step);
    }
    cancel.check()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CancellationSource, WordTimestamp};
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::thread::ThreadId;

    struct ThreadRecordingDecoder {
        thread_ids: Arc<Mutex<Vec<ThreadId>>>,
        active_in_call: Arc<AtomicUsize>,
        saw_overlap: Arc<AtomicBool>,
        delay: Duration,
    }

    impl LocalDecoder for ThreadRecordingDecoder {
        fn transcribe(
            &mut self,
            samples_16k: &[f32],
            language: Option<&str>,
        ) -> Result<Transcript, EngineError> {
            let prev = self.active_in_call.fetch_add(1, Ordering::SeqCst);
            if prev != 0 {
                self.saw_overlap.store(true, Ordering::SeqCst);
            }
            self.thread_ids
                .lock()
                .expect("lock thread_ids")
                .push(thread::current().id());
            if !self.delay.is_zero() {
                thread::sleep(self.delay);
            }
            self.active_in_call.fetch_sub(1, Ordering::SeqCst);

            let duration_s = samples_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);
            let label = language.unwrap_or("none");
            Ok(Transcript {
                text: format!("chunk[{label}]"),
                words: vec![WordTimestamp {
                    text: format!("chunk[{label}]"),
                    start_s: 0.0,
                    end_s: duration_s,
                }],
                segments: vec![crate::TranscriptSegment {
                    text: format!("chunk[{label}]"),
                    start_s: 0.0,
                    end_s: duration_s,
                }],
                audio_processed_s: duration_s,
            })
        }

        fn runtime_version(&self) -> String {
            "0.1.0-test".to_owned()
        }
    }

    #[test]
    fn worker_applies_defaults_without_reloading_and_refuses_late_updates() {
        struct Defaults(bool);
        impl LocalDecoder for Defaults {
            fn runtime_version(&self) -> String {
                "test".into()
            }

            fn set_clean_transcript(&mut self, clean: bool) -> Result<(), EngineError> {
                assert_eq!(thread::current().name(), Some("ow-speech"));
                self.0 = clean;
                Ok(())
            }

            fn transcribe(
                &mut self,
                _: &[f32],
                lang: Option<&str>,
            ) -> Result<Transcript, EngineError> {
                Ok(Transcript {
                    text: format!("{} {}", lang.unwrap_or("none"), self.0),
                    ..Default::default()
                })
            }
        }
        let backend = ParakeetBackend::with_factory(
            Arc::new(|params| Ok(Box::new(Defaults(params.clean_transcript)))),
            false,
        );
        let load = || {
            backend
                .load_model(ModelLoadConfig {
                    model_key: "cohere-transcribe-2.0-nano".into(),
                    engine: EngineKind::TranscribeCpp,
                    default_language: "en".into(),
                    ..Default::default()
                })
                .unwrap()
                .generation
        };
        let run = |language| {
            backend
                .transcribe(
                    &[0.15; 16000],
                    &TranscribeOptions {
                        language,
                        ..Default::default()
                    },
                    None,
                )
                .unwrap()
                .text
        };

        let generation = load();
        backend
            .set_defaults(generation, Some("es"), Some(false))
            .unwrap();
        assert_eq!(run(None), "es false");
        assert_eq!(run(Some("fr".into())), "fr false");
        assert_eq!(backend.runtime_info().generation, generation);
        assert_ne!(load(), generation);
        assert!(
            backend
                .set_defaults(generation, Some("ru"), Some(false))
                .is_err()
        );
        assert_eq!(run(None), "en true");
    }

    #[test]
    fn load_warms_supported_decoders_and_resets_even_a_failed_preview() {
        struct ColdDecoder(Arc<Mutex<Vec<&'static str>>>);
        impl LocalDecoder for ColdDecoder {
            fn runtime_version(&self) -> String {
                "test".into()
            }

            fn transcribe(
                &mut self,
                pcm: &[f32],
                _: Option<&str>,
            ) -> Result<Transcript, EngineError> {
                assert_eq!(thread::current().name(), Some("ow-speech"));
                assert_eq!(pcm.len(), TARGET_SAMPLE_RATE as usize);
                assert!(pcm.iter().any(|v| v.abs() > crate::SILENCE_PEAK));
                self.0.lock().unwrap().push("decode");
                Ok(Transcript::default())
            }

            fn stream(
                &mut self,
                _id: u64,
                _peer_language: Option<&str>,
                pcm: &[f32],
                begin: bool,
                finish: bool,
            ) -> Result<StreamUpdate, EngineError> {
                assert!(begin && finish);
                assert_eq!(pcm.len(), TARGET_SAMPLE_RATE as usize / 2);
                assert!(pcm.iter().all(|v| *v == 0.));
                self.0.lock().unwrap().push("stream");
                Err(EngineError::Inference("cold start".into()))
            }

            fn reset_stream(&mut self, _id: u64) {
                self.0.lock().unwrap().push("reset");
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let log = events.clone();
        let backend = ParakeetBackend::start_worker(WorkerConfig {
            factory: Arc::new(move |_| Ok(Box::new(ColdDecoder(log.clone())))),
            validate_runtime_folder: false,
            warm_after_load: true,
        });
        for (key, expected) in [
            ("parakeet-unified-en", vec!["decode", "stream", "reset"]),
            ("nemotron-3.5", vec!["decode", "stream", "reset"]),
            ("parakeet-110m-en", vec!["decode"]),
            ("cohere-transcribe-2.0", vec!["decode"]),
            ("qwen-0.6b", vec![]),
        ] {
            events.lock().unwrap().clear();
            let status = backend
                .load_model(ModelLoadConfig {
                    model_key: key.to_owned(),
                    engine: if key == "nemotron-3.5" {
                        EngineKind::Nemotron
                    } else {
                        EngineKind::TranscribeCpp
                    },
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(status.state, ReadyState::Ready);
            assert_eq!(*events.lock().unwrap(), expected, "{key}");
        }
    }

    #[test]
    fn parakeet_auto_device_falls_back_to_cpu_when_gpu_init_fails() {
        let attempted = Arc::new(Mutex::new(Vec::<ActiveDevice>::new()));
        let attempted_clone = Arc::clone(&attempted);

        let factory: DecoderFactory = Arc::new(move |params| {
            attempted_clone.lock().expect("lock").push(params.device);
            if params.device.is_gpu() {
                return Err(EngineError::Inference(
                    "CUDA driver insufficient".to_owned(),
                ));
            }
            Ok(Box::new(ThreadRecordingDecoder {
                thread_ids: Arc::new(Mutex::new(Vec::new())),
                active_in_call: Arc::new(AtomicUsize::new(0)),
                saw_overlap: Arc::new(AtomicBool::new(false)),
                delay: Duration::ZERO,
            }))
        });

        let backend = ParakeetBackend::with_factory(factory, false);
        let info = backend
            .load_model(ModelLoadConfig {
                requested_device: DevicePreference::Auto,
                ..ModelLoadConfig::default()
            })
            .expect("Auto must fall back to CPU");

        assert_eq!(info.state, ReadyState::Ready);
        assert_eq!(info.active_device, Some(ActiveDevice::Cpu));
        assert_eq!(info.device_info, "Parakeet TDT 0.6B v3 | cpu");
        assert_eq!(
            info.cpu_fallback_note.as_deref(),
            Some("Parakeet TDT 0.6B v3 is using the CPU. CUDA driver insufficient")
        );
        assert_eq!(
            *attempted.lock().expect("lock"),
            vec![ActiveDevice::Cuda { index: 0 }, ActiveDevice::Cpu]
        );
    }

    #[test]
    fn parakeet_explicit_gpu_does_not_fall_back_to_cpu() {
        let attempted = Arc::new(Mutex::new(Vec::<ActiveDevice>::new()));
        let attempted_clone = Arc::clone(&attempted);

        let factory: DecoderFactory = Arc::new(move |params| {
            attempted_clone.lock().expect("lock").push(params.device);
            Err(EngineError::Inference("CUDA OOM".to_owned()))
        });

        let backend = ParakeetBackend::with_factory(factory, false);
        let err = backend
            .load_model(ModelLoadConfig {
                requested_device: DevicePreference::Cuda,
                ..ModelLoadConfig::default()
            })
            .expect_err("Explicit CUDA must fail without CPU fallback");

        assert!(err.to_string().contains("CUDA OOM"));
        assert_eq!(backend.runtime_info().state, ReadyState::Failed);
        assert_eq!(backend.runtime_info().cpu_fallback_note, None);
        assert_eq!(
            *attempted.lock().expect("lock"),
            vec![ActiveDevice::Cuda { index: 0 }]
        );
    }

    #[test]
    fn parakeet_serializes_all_ffi_calls_on_single_dedicated_worker_thread() {
        let thread_ids = Arc::new(Mutex::new(Vec::<ThreadId>::new()));
        let active_in_call = Arc::new(AtomicUsize::new(0));
        let saw_overlap = Arc::new(AtomicBool::new(false));
        let create_thread = Arc::new(Mutex::new(None::<ThreadId>));

        let tid_ref = Arc::clone(&thread_ids);
        let active_ref = Arc::clone(&active_in_call);
        let overlap_ref = Arc::clone(&saw_overlap);
        let create_ref = Arc::clone(&create_thread);

        let factory: DecoderFactory = Arc::new(move |_| {
            *create_ref.lock().expect("lock") = Some(thread::current().id());
            Ok(Box::new(ThreadRecordingDecoder {
                thread_ids: Arc::clone(&tid_ref),
                active_in_call: Arc::clone(&active_ref),
                saw_overlap: Arc::clone(&overlap_ref),
                delay: Duration::from_millis(10),
            }))
        });

        let caller_tid = thread::current().id();
        let backend = Arc::new(ParakeetBackend::with_factory(factory, false));
        backend
            .load_model(ModelLoadConfig {
                requested_device: DevicePreference::Cpu,
                ..ModelLoadConfig::default()
            })
            .expect("load model");

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let b = Arc::clone(&backend);
                thread::spawn(move || {
                    let pcm = vec![0.1_f32; 1600];
                    b.transcribe(&pcm, &TranscribeOptions::default(), None)
                        .expect("transcribe")
                })
            })
            .collect();

        for h in handles {
            let t = h.join().expect("join caller");
            assert_eq!(t.text, "chunk[auto]");
        }

        assert!(
            !saw_overlap.load(Ordering::SeqCst),
            "decoder calls must never overlap concurrently"
        );
        let recorded = thread_ids.lock().expect("lock");
        assert_eq!(recorded.len(), 4);
        let unique: HashSet<ThreadId> = recorded.iter().copied().collect();
        assert_eq!(
            unique.len(),
            1,
            "all FFI calls must run on one worker thread"
        );
        let worker_tid = *unique.iter().next().expect("worker tid");
        assert_ne!(worker_tid, caller_tid, "must not run on caller thread");
        assert_eq!(
            *create_thread.lock().expect("lock"),
            Some(worker_tid),
            "recognizer creation and transcription must share the same worker thread"
        );
    }

    #[test]
    fn fake_backend_supports_progress_fallback_and_cancellation() {
        let fake = FakeSpeechBackend::new();
        fake.set_fail_gpu_init(Some("no CUDA device"));
        let info = fake
            .load_model(ModelLoadConfig {
                requested_device: DevicePreference::Auto,
                ..ModelLoadConfig::default()
            })
            .expect("Auto fallback");
        assert_eq!(info.active_device, Some(ActiveDevice::Cpu));
        assert!(
            info.cpu_fallback_note
                .as_deref()
                .is_some_and(|n| n.contains("no CUDA device"))
        );

        let updates = Arc::new(Mutex::new(Vec::<ProgressUpdate>::new()));
        let updates_cb = Arc::clone(&updates);
        let cb: ProgressCallback = Arc::new(move |u| {
            updates_cb.lock().expect("lock").push(u);
        });

        let pcm = vec![0.2_f32; 3200];
        let transcript = fake
            .transcribe(&pcm, &TranscribeOptions::default(), Some(cb))
            .expect("transcribe");
        assert!(transcript.text.contains("3200"));
        assert!(updates.lock().expect("lock").len() >= 2);

        // Cancellation during latency returns EngineError::Canceled.
        fake.set_latency(Duration::from_millis(200));
        let cancel_source = CancellationSource::new();
        let cancel_trigger = cancel_source.clone();
        let bg = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            cancel_trigger.cancel();
        });
        let err = fake
            .transcribe(
                &pcm,
                &TranscribeOptions {
                    cancel: cancel_source.token(),
                    ..TranscribeOptions::default()
                },
                None,
            )
            .expect_err("canceled transcribe must return Canceled");
        bg.join().expect("join cancel thread");
        assert!(matches!(err, EngineError::Canceled));
    }

    #[test]
    fn parakeet_skips_silent_windows_and_shifts_long_audio_timestamps() {
        let factory: DecoderFactory = Arc::new(|_| {
            Ok(Box::new(ThreadRecordingDecoder {
                thread_ids: Arc::new(Mutex::new(Vec::new())),
                active_in_call: Arc::new(AtomicUsize::new(0)),
                saw_overlap: Arc::new(AtomicBool::new(false)),
                delay: Duration::ZERO,
            }))
        });
        let backend = ParakeetBackend::with_factory(factory, false);
        backend
            .load_model(ModelLoadConfig {
                requested_device: DevicePreference::Cpu,
                ..ModelLoadConfig::default()
            })
            .expect("load");

        // Pure silence is skipped cleanly.
        let silent = vec![0.0_f32; 8000];
        let res = backend
            .transcribe(&silent, &TranscribeOptions::default(), None)
            .expect("silent ok");
        assert!(res.text.is_empty());

        // 35 seconds of audible audio splits into 2 windows with shifted second-window timestamps.
        let long_pcm = vec![0.1_f32; 35 * TARGET_SAMPLE_RATE as usize];
        let res = backend
            .transcribe(
                &long_pcm,
                &TranscribeOptions {
                    language: Some("en".to_owned()),
                    ..TranscribeOptions::default()
                },
                None,
            )
            .expect("long transcribe");
        assert_eq!(res.text, "chunk[en] chunk[en]");
        assert_eq!(res.segments.len(), 2);
        assert!(
            (res.segments[1].start_s - 24.1).abs() < 1e-6,
            "expected second window at 24.1s, got {}",
            res.segments[1].start_s
        );
        assert!((res.audio_processed_s - 35.0).abs() < 1e-6);
    }

    #[test]
    fn parakeet_validates_runtime_folder_and_handles_unload_generation() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("mkdir bin");
        std::fs::write(bin.join(crate::runtime::runtime_library_name()), b"stub")
            .expect("write runtime stub");
        std::fs::write(bin.join("ggml-cpu.dll"), b"stub").expect("write cpu stub");

        let factory: DecoderFactory = Arc::new(|_| {
            Ok(Box::new(ThreadRecordingDecoder {
                thread_ids: Arc::new(Mutex::new(Vec::new())),
                active_in_call: Arc::new(AtomicUsize::new(0)),
                saw_overlap: Arc::new(AtomicBool::new(false)),
                delay: Duration::ZERO,
            }))
        });

        let backend = ParakeetBackend::with_factory(factory, true);

        // Explicit CUDA against CPU-only runtime directory fails with RuntimeMissing.
        let gpu_err = backend
            .load_model(ModelLoadConfig {
                runtime_dir: dir.path().to_path_buf(),
                requested_device: DevicePreference::Cuda,
                ..ModelLoadConfig::default()
            })
            .expect_err("explicit CUDA on CPU runtime dir must fail");
        assert!(matches!(gpu_err, EngineError::RuntimeMissing(_)));
        assert!(
            gpu_err
                .to_string()
                .contains("holds a CPU build of NeMo-Speech.cpp")
        );
        assert_eq!(backend.runtime_info().state, ReadyState::RuntimeMissing);

        // Auto against CPU-only runtime directory succeeds on CPU with no fallback warning.
        let ok = backend
            .load_model(ModelLoadConfig {
                runtime_dir: dir.path().to_path_buf(),
                requested_device: DevicePreference::Auto,
                ..ModelLoadConfig::default()
            })
            .expect("Auto on CPU runtime dir succeeds");
        assert_eq!(ok.active_device, Some(ActiveDevice::Cpu));
        assert_eq!(ok.cpu_fallback_note, None);
        let gen_loaded = ok.generation;

        // Unload increments generation and subsequent transcribe returns NotLoaded.
        backend.unload().expect("unload ok");
        assert!(backend.runtime_info().generation > gen_loaded);
        assert_eq!(backend.runtime_info().state, ReadyState::Offline);
        let err = backend
            .transcribe(&[0.2_f32; 1600], &TranscribeOptions::default(), None)
            .expect_err("transcribe after unload must fail");
        assert!(matches!(err, EngineError::NotLoaded(_)));
    }
}
