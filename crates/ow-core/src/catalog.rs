//! Speech model catalog, language catalog, component descriptors, and engine resolution rules.
//!
//! Pure data and resolution logic (zero filesystem or network I/O) mirroring OpenWhisper's
//! `speech_catalog`, `dictation_language`, `speech_endpoints`, `components`, and
//! `engine_resolution` services together with the deliberate contracts in
//! `docs/port/differences.md`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::identity::AppIdentity;
use crate::settings::{AppSettings, MeetingAsrSource};

/// Component compatibility API revision.
pub const COMPONENT_API_VERSION: u32 = 1;
/// Minimum NVIDIA CUDA compute capability supported by the CUDA NeMo-Speech.cpp build (Turing+).
pub const CUDA_MIN_COMPUTE_CAPABILITY: (u32, u32) = (7, 5);
/// Placeholder all-zero SHA-256 digest marking an unpublished archive.
const PLACEHOLDER_SHA256: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Standard component identifiers.
pub mod component_id {
    pub const ASR_NVIDIA_CPU: &str = "asr-nvidia-cpu";
    pub const ASR_NVIDIA_CUDA: &str = "asr-nvidia-cuda";
    pub const ASR_NVIDIA_VULKAN: &str = "asr-nvidia-vulkan";
    pub const ASR_NVIDIA_METAL: &str = "asr-nvidia-metal";
    pub const ASR_TRANSCRIBE: &str = "asr-transcribe";
    pub const ONNXRUNTIME_CPU: &str = "onnxruntime-cpu";
    pub const ASR_PARAKEET_MLX: &str = "asr-parakeet-mlx";
}

// ---------------------------------------------------------------------------
// Platform & Host Capabilities
// ---------------------------------------------------------------------------

/// Canonical platform tags used by component and model catalogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformTag {
    WinAmd64,
    LinuxX86_64,
    LinuxAarch64,
    DarwinArm64,
    DarwinX86_64,
}

impl PlatformTag {
    /// Wire/catalog string identifier (e.g. `"win_amd64"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WinAmd64 => "win_amd64",
            Self::LinuxX86_64 => "linux_x86_64",
            Self::LinuxAarch64 => "linux_aarch64",
            Self::DarwinArm64 => "darwin_arm64",
            Self::DarwinX86_64 => "darwin_x86_64",
        }
    }

    /// Resolve a platform tag from OS and CPU architecture names.
    #[must_use]
    pub fn from_os_arch(os: &str, arch: &str) -> Option<Self> {
        let os_norm = os.trim().to_ascii_lowercase();
        let arch_norm = arch.trim().to_ascii_lowercase();
        let is_x64 = matches!(arch_norm.as_str(), "amd64" | "x86_64" | "x64");
        let is_arm64 = matches!(arch_norm.as_str(), "arm64" | "aarch64");

        if os_norm.starts_with("win") {
            is_x64.then_some(Self::WinAmd64)
        } else if os_norm.starts_with("linux") {
            if is_x64 {
                Some(Self::LinuxX86_64)
            } else if is_arm64 {
                Some(Self::LinuxAarch64)
            } else {
                None
            }
        } else if os_norm == "darwin" || os_norm == "macos" {
            if is_arm64 {
                Some(Self::DarwinArm64)
            } else if is_x64 {
                Some(Self::DarwinX86_64)
            } else {
                None
            }
        } else {
            None
        }
    }

    /// Platform tag for the compiled target, if supported.
    #[must_use]
    pub fn current() -> Option<Self> {
        Self::from_os_arch(std::env::consts::OS, std::env::consts::ARCH)
    }
}

/// Detected NVIDIA GPU hardware metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvidiaGpuInfo {
    pub name: String,
    pub compute_capability: Option<(u32, u32)>,
}

impl NvidiaGpuInfo {
    /// Display-friendly GPU name with leading vendor/brand prefixes stripped.
    #[must_use]
    pub fn short_name(&self) -> String {
        short_gpu_name(&self.name)
    }
}

/// Full detected NVIDIA GPU metadata including VRAM in MiB (`services/gpu_info.py::NvidiaGpu`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvidiaGpu {
    pub name: String,
    pub total_mib: u64,
    pub compute_capability: Option<(u32, u32)>,
}

impl NvidiaGpu {
    /// Construct an [`NvidiaGpu`] descriptor.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        total_mib: u64,
        compute_capability: Option<(u32, u32)>,
    ) -> Self {
        Self {
            name: name.into(),
            total_mib,
            compute_capability,
        }
    }

    /// Display-friendly GPU name (`services/gpu_info.py::NvidiaGpu.short_name`).
    #[must_use]
    pub fn short_name(&self) -> String {
        short_gpu_name(&self.name)
    }

    /// Convert into [`NvidiaGpuInfo`] for [`HostCapabilities`].
    #[must_use]
    pub fn to_info(&self) -> NvidiaGpuInfo {
        NvidiaGpuInfo {
            name: self.name.clone(),
            compute_capability: self.compute_capability,
        }
    }
}

impl From<&NvidiaGpu> for NvidiaGpuInfo {
    fn from(gpu: &NvidiaGpu) -> Self {
        gpu.to_info()
    }
}

/// Strip leading `"NVIDIA "`, `"GeForce "`, and `"Quadro "` prefixes in order,
/// falling back to the original string if stripping leaves it empty.
#[must_use]
pub fn short_gpu_name(name: &str) -> String {
    let mut s = name;
    for prefix in ["NVIDIA ", "GeForce ", "Quadro "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
        }
    }
    if s.is_empty() {
        name.to_owned()
    } else {
        s.to_owned()
    }
}

/// Format GPU memory in MiB as `"{gb:.1} GB"` (`services/gpu_info.py::format_gb`).
#[must_use]
pub fn format_gb(mib: u64) -> String {
    format!("{:.1} GB", (mib as f64) / 1024.0)
}

/// Pure snapshot of host hardware and installed components for engine resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostCapabilities {
    pub platform: Option<PlatformTag>,
    pub installed_components: BTreeSet<String>,
    pub nvidia_gpu: Option<NvidiaGpuInfo>,
    pub macos_version: Option<Vec<u32>>,
    /// When a user-supplied `runtime_dir` is set: `Some(true)` if the runtime library exists,
    /// `Some(false)` if missing, `None` if not probed/applicable.
    pub custom_runtime_dir_has_library: Option<bool>,
    /// When a user-supplied `runtime_dir` has a library: whether it includes a GPU backend.
    pub custom_runtime_dir_has_gpu: Option<bool>,
}

impl HostCapabilities {
    /// Returns `true` if `component_id` is marked installed on this host.
    #[must_use]
    pub fn is_installed(&self, component_id: &str) -> bool {
        self.installed_components.contains(component_id)
    }

    /// Returns `true` when running on Apple Silicon (`darwin_arm64`).
    #[must_use]
    pub fn is_apple_silicon(&self) -> bool {
        self.platform == Some(PlatformTag::DarwinArm64)
    }
}

// ---------------------------------------------------------------------------
// Speech Models & Cloud Endpoints Catalog
// ---------------------------------------------------------------------------

/// Speech backend family identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechBackendKind {
    Parakeet,
    ParakeetUnified,
    Nemotron,
    CohereTranscribe,
    QwenAsr,
    Moonshine,
    LocalWhisper,
    Api,
    Remote,
}

impl SpeechBackendKind {
    /// Canonical backend ID stored in `selected_model`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parakeet => "parakeet",
            Self::ParakeetUnified => "parakeet_unified",
            Self::Nemotron => "nemotron",
            Self::CohereTranscribe => "cohere_transcribe",
            Self::QwenAsr => "qwen_asr",
            Self::Moonshine => "moonshine",
            Self::LocalWhisper => "local_whisper",
            Self::Api => "api",
            Self::Remote => "remote",
        }
    }

    /// Display label shown in UI pickers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Parakeet => "Parakeet",
            Self::ParakeetUnified => "Parakeet Unified",
            Self::Nemotron => "Nemotron",
            Self::CohereTranscribe => "Cohere Transcribe",
            Self::QwenAsr => "Qwen3-ASR",
            Self::Moonshine => "Moonshine",
            Self::LocalWhisper => "Local Whisper",
            Self::Api => "API",
            Self::Remote => "Remote computer",
        }
    }

    /// Parse a backend identifier string.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "parakeet" => Some(Self::Parakeet),
            "parakeet_unified" => Some(Self::ParakeetUnified),
            "nemotron" => Some(Self::Nemotron),
            "cohere_transcribe" => Some(Self::CohereTranscribe),
            "qwen_asr" => Some(Self::QwenAsr),
            "moonshine" => Some(Self::Moonshine),
            "local_whisper" => Some(Self::LocalWhisper),
            "api" | "api_whisper" | "api_gpt4o" | "api_gpt4o_mini" => Some(Self::Api),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }

    /// Whether this backend executes locally on this machine.
    #[must_use]
    pub const fn is_local(self) -> bool {
        !matches!(self, Self::Api | Self::Remote)
    }
}

/// Pinned downloadable file artifact for a speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ModelArtifact {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size_bytes: u64,
}

/// Static catalog descriptor for a local speech recognition model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SpeechModelDescriptor {
    pub key: &'static str,
    pub backend: &'static str,
    pub family: &'static str,
    pub label: &'static str,
    pub purpose: &'static str,
    pub license: &'static str,
    pub languages_summary: &'static str,
    pub language_codes: &'static [&'static str],
    pub streaming: bool,
    pub meeting_supported: bool,
    pub stream_final: bool,
    pub warmup: bool,
    pub incremental: bool,
    pub preview: bool,
    pub native_stream_preview: bool,
    pub canonical_id: &'static str,
    pub repo: &'static str,
    pub revision: &'static str,
    pub artifacts: &'static [ModelArtifact],
}

use crate::speech_models::EUROPEAN_LANGUAGES;
pub use crate::speech_models::SPEECH_MODELS;

/// Whether `backend` runs a model on this computer.
#[must_use]
pub fn is_local_backend(backend: &str) -> bool {
    SPEECH_MODELS.iter().any(|m| m.backend == backend)
}

/// Whether `backend` runs on transcribe.cpp. The other local ones run on NeMo-Speech.cpp.
#[must_use]
pub fn uses_transcribe_cpp(backend: &str) -> bool {
    matches!(
        backend,
        "parakeet_unified" | "qwen_asr" | "cohere_transcribe" | "local_whisper" | "moonshine"
    )
}

/// Whisper model choice descriptor (for Whisper compatibility and cloud/remote listings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WhisperModelDescriptor {
    pub key: &'static str,
    pub label: &'static str,
    pub english_only: bool,
}

/// Built-in Whisper model identifiers matching `config.WHISPER_MODEL_CHOICES`.
pub const WHISPER_MODELS: &[WhisperModelDescriptor] = &[
    WhisperModelDescriptor {
        key: "auto",
        label: "Auto",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "tiny",
        label: "Whisper Tiny",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "tiny.en",
        label: "Whisper Tiny (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "base",
        label: "Whisper Base",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "base.en",
        label: "Whisper Base (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "small",
        label: "Whisper Small",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "small.en",
        label: "Whisper Small (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "medium",
        label: "Whisper Medium",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "medium.en",
        label: "Whisper Medium (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "large-v1",
        label: "Whisper Large v1",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "large-v2",
        label: "Whisper Large v2",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "large-v3",
        label: "Whisper Large v3",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "turbo",
        label: "Whisper Large v3 Turbo",
        english_only: false,
    },
    WhisperModelDescriptor {
        key: "distil-small.en",
        label: "Distil-Whisper Small (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "distil-medium.en",
        label: "Distil-Whisper Medium (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "distil-large-v2",
        label: "Distil-Whisper Large v2 (English)",
        english_only: true,
    },
    WhisperModelDescriptor {
        key: "distil-large-v3",
        label: "Distil-Whisper Large v3 (English)",
        english_only: true,
    },
];

/// Cloud or self-hosted HTTP speech transcription endpoint preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CloudSpeechEndpoint {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: Option<&'static str>,
    pub api_key_env: &'static str,
    pub default_model: &'static str,
    pub known_models: &'static [&'static str],
    pub hosted: bool,
    pub protocol: &'static str,
    pub description: &'static str,
}

/// Built-in cloud and self-hosted transcription endpoints (`speech_endpoints.py`).
pub const CLOUD_SPEECH_ENDPOINTS: &[CloudSpeechEndpoint] = &[
    CloudSpeechEndpoint {
        id: "openai",
        name: "OpenAI",
        base_url: Some("https://api.openai.com/v1"),
        api_key_env: "OPENAI_API_KEY",
        default_model: "gpt-transcribe",
        known_models: &[
            "gpt-transcribe",
            "gpt-4o-transcribe",
            "gpt-4o-mini-transcribe",
            "whisper-1",
            "gpt-6.3-astra",
        ],
        hosted: true,
        protocol: "openai",
        description: "OpenAI speech models. Needs an OpenAI API key.",
    },
    CloudSpeechEndpoint {
        id: "groq",
        name: "Groq",
        base_url: Some("https://api.groq.com/openai/v1"),
        api_key_env: "GROQ_API_KEY",
        default_model: "whisper-large-v3-turbo",
        known_models: &["whisper-large-v3-turbo", "whisper-large-v3"],
        hosted: true,
        protocol: "openai",
        description: "Open-weights Whisper models hosted by Groq. Needs a Groq API key.",
    },
    CloudSpeechEndpoint {
        id: "assemblyai",
        name: "AssemblyAI",
        base_url: Some("https://dictation.assemblyai.com/v1"),
        api_key_env: "ASSEMBLYAI_API_KEY",
        default_model: "cleaned",
        known_models: &["cleaned", "verbatim"],
        hosted: true,
        protocol: "assemblyai_dictation",
        description: "AssemblyAI's Dictation API returning cleaned or verbatim transcripts.",
    },
    CloudSpeechEndpoint {
        id: "cohere",
        name: "Cohere",
        base_url: Some("https://api.cohere.com/v2"),
        api_key_env: "COHERE_API_KEY",
        default_model: "cohere-transcribe-2.0",
        known_models: &["cohere-transcribe-2.0", "cohere-transcribe-2.0-nano"],
        hosted: true,
        protocol: "cohere",
        description: "Cohere Transcribe 2 models across 14 languages.",
    },
    CloudSpeechEndpoint {
        id: "gemini",
        name: "Google Gemini",
        base_url: Some("https://generativelanguage.googleapis.com/v1beta"),
        api_key_env: "GEMINI_API_KEY",
        default_model: "gemini-4-hydrogen",
        known_models: &[
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-4-argon",
            "gemini-4-carbon",
            "gemini-transcribe-1",
        ],
        hosted: true,
        protocol: "gemini",
        description: "Google Gemini speech transcription models.",
    },
    CloudSpeechEndpoint {
        id: "speaches",
        name: "Speaches",
        base_url: Some("http://127.0.0.1:8000/v1"),
        api_key_env: "",
        default_model: "Systran/faster-whisper-small",
        known_models: &[],
        hosted: false,
        protocol: "openai",
        description: "Self-hosted Speaches OpenAI-compatible server.",
    },
    CloudSpeechEndpoint {
        id: "localai",
        name: "LocalAI",
        base_url: Some("http://127.0.0.1:8080/v1"),
        api_key_env: "",
        default_model: "whisper-1",
        known_models: &[],
        hosted: false,
        protocol: "openai",
        description: "Self-hosted LocalAI server.",
    },
    CloudSpeechEndpoint {
        id: "vllm",
        name: "vLLM",
        base_url: Some("http://127.0.0.1:8000/v1"),
        api_key_env: "",
        default_model: "openai/whisper-large-v3-turbo",
        known_models: &[],
        hosted: false,
        protocol: "openai",
        description: "Self-hosted vLLM server running a Whisper model.",
    },
    CloudSpeechEndpoint {
        id: "whisper_cpp",
        name: "whisper.cpp",
        base_url: Some("http://127.0.0.1:8080/v1"),
        api_key_env: "",
        default_model: "whisper-1",
        known_models: &[],
        hosted: false,
        protocol: "openai",
        description: "Self-hosted whisper.cpp whisper-server.",
    },
    CloudSpeechEndpoint {
        id: "custom",
        name: "Custom server",
        base_url: None,
        api_key_env: "",
        default_model: "whisper-1",
        known_models: &[],
        hosted: false,
        protocol: "openai",
        description: "Any server with an OpenAI-compatible /audio/transcriptions route.",
    },
];

/// Look up a native local speech model by key.
#[must_use]
pub fn find_speech_model(key: &str) -> Option<&'static SpeechModelDescriptor> {
    SPEECH_MODELS.iter().find(|m| m.key == key)
}

/// Look up a Whisper model descriptor by key.
#[must_use]
pub fn find_whisper_model(key: &str) -> Option<&'static WhisperModelDescriptor> {
    WHISPER_MODELS.iter().find(|m| m.key == key)
}

/// Look up a cloud/self-hosted speech endpoint preset by id.
#[must_use]
pub fn find_cloud_endpoint(id: &str) -> Option<&'static CloudSpeechEndpoint> {
    CLOUD_SPEECH_ENDPOINTS.iter().find(|e| e.id == id)
}

/// Default local model key for a native backend (`"parakeet"` or `"parakeet_unified"`).
pub fn default_model_for_backend(backend: &str) -> CoreResult<&'static str> {
    SPEECH_MODELS
        .iter()
        .find(|m| m.backend == backend)
        .map(|m| m.key)
        .ok_or_else(|| CoreError::UnknownBackend(backend.to_owned()))
}

/// Backend ID owning a model key; falls back to `"local_whisper"` for unknown/Whisper names.
#[must_use]
pub fn backend_of_model(model_key: &str) -> &'static str {
    find_speech_model(model_key)
        .map(|m| m.backend)
        .unwrap_or("local_whisper")
}

/// Selected model for `backend` from settings, never crossing model families.
pub fn selected_model_for_backend(settings: &AppSettings, backend: &str) -> CoreResult<String> {
    if let Some(saved) = settings.speech.local_asr_models.get(backend)
        && let Some(model) = crate::custom_speech::descriptor(settings, saved)
        && model.backend == backend
    {
        return Ok(saved.clone());
    }
    // Whisper's choice has a setting of its own, from before there were other local models.
    if backend == "local_whisper"
        && let Some(saved) = settings.extra.get("whisper_model").and_then(|v| v.as_str())
        && let Some(model) = find_speech_model(saved)
        && model.backend == backend
    {
        return Ok(model.key.to_owned());
    }
    Ok(default_model_for_backend(backend)?.to_owned())
}

/// Selected compute device for `backend` (`"auto"`, `"cpu"`, or `"cuda"`).
#[must_use]
pub fn selected_device_for_backend(settings: &AppSettings, backend: &str) -> String {
    let saved = settings
        .speech
        .local_asr_devices
        .get(backend)
        .map(String::as_str)
        .unwrap_or("");
    if backend == "parakeet_mlx" {
        return match saved {
            "auto" | "cpu" => saved.to_owned(),
            _ => "auto".to_owned(),
        };
    }
    if backend == "moonshine" {
        return "cpu".to_owned();
    }
    match saved {
        "auto" | "cpu" | "cuda" | "vulkan" | "metal" => saved.to_owned(),
        _ => "auto".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Language Catalog
// ---------------------------------------------------------------------------

/// Speech/meeting language entry (ISO 639-1 code + display name + short chip label).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LanguageInfo {
    pub code: &'static str,
    pub name: &'static str,
    pub short_label: &'static str,
}

/// Auto-detect sentinel code.
pub const AUTO_LANGUAGE_CODE: &str = "auto";

/// Full OpenWhisper language catalog (29 entries matching `MeetingLanguage.CHOICES`).
pub const LANGUAGES: &[LanguageInfo] = &[
    LanguageInfo {
        code: "auto",
        name: "Detect automatically",
        short_label: "AUTO",
    },
    LanguageInfo {
        code: "en",
        name: "English",
        short_label: "EN",
    },
    LanguageInfo {
        code: "es",
        name: "Spanish",
        short_label: "ES",
    },
    LanguageInfo {
        code: "fr",
        name: "French",
        short_label: "FR",
    },
    LanguageInfo {
        code: "de",
        name: "German",
        short_label: "DE",
    },
    LanguageInfo {
        code: "it",
        name: "Italian",
        short_label: "IT",
    },
    LanguageInfo {
        code: "pt",
        name: "Portuguese",
        short_label: "PT",
    },
    LanguageInfo {
        code: "nl",
        name: "Dutch",
        short_label: "NL",
    },
    LanguageInfo {
        code: "pl",
        name: "Polish",
        short_label: "PL",
    },
    LanguageInfo {
        code: "ru",
        name: "Russian",
        short_label: "RU",
    },
    LanguageInfo {
        code: "uk",
        name: "Ukrainian",
        short_label: "UK",
    },
    LanguageInfo {
        code: "tr",
        name: "Turkish",
        short_label: "TR",
    },
    LanguageInfo {
        code: "ar",
        name: "Arabic",
        short_label: "AR",
    },
    LanguageInfo {
        code: "he",
        name: "Hebrew",
        short_label: "HE",
    },
    LanguageInfo {
        code: "hi",
        name: "Hindi",
        short_label: "HI",
    },
    LanguageInfo {
        code: "zh",
        name: "Chinese",
        short_label: "ZH",
    },
    LanguageInfo {
        code: "ja",
        name: "Japanese",
        short_label: "JA",
    },
    LanguageInfo {
        code: "ko",
        name: "Korean",
        short_label: "KO",
    },
    LanguageInfo {
        code: "vi",
        name: "Vietnamese",
        short_label: "VI",
    },
    LanguageInfo {
        code: "th",
        name: "Thai",
        short_label: "TH",
    },
    LanguageInfo {
        code: "id",
        name: "Indonesian",
        short_label: "ID",
    },
    LanguageInfo {
        code: "sv",
        name: "Swedish",
        short_label: "SV",
    },
    LanguageInfo {
        code: "da",
        name: "Danish",
        short_label: "DA",
    },
    LanguageInfo {
        code: "no",
        name: "Norwegian",
        short_label: "NO",
    },
    LanguageInfo {
        code: "fi",
        name: "Finnish",
        short_label: "FI",
    },
    LanguageInfo {
        code: "cs",
        name: "Czech",
        short_label: "CS",
    },
    LanguageInfo {
        code: "el",
        name: "Greek",
        short_label: "EL",
    },
    LanguageInfo {
        code: "ro",
        name: "Romanian",
        short_label: "RO",
    },
    LanguageInfo {
        code: "hu",
        name: "Hungarian",
        short_label: "HU",
    },
];

/// Look up a language entry by ISO code (case-insensitive).
#[must_use]
pub fn find_language(code: &str) -> Option<&'static LanguageInfo> {
    let norm = code.trim().to_ascii_lowercase();
    LANGUAGES.iter().find(|lang| lang.code == norm)
}

/// Human-readable display label for a language code (falls back to the code itself).
#[must_use]
pub fn language_label(code: &str) -> String {
    find_language(code)
        .map(|l| l.name.to_owned())
        .unwrap_or_else(|| code.to_owned())
}

/// Short chip label for a language code (e.g. `"EN"`, `"AUTO"`).
#[must_use]
pub fn language_short_label(code: &str) -> String {
    if code.eq_ignore_ascii_case(AUTO_LANGUAGE_CODE) {
        "AUTO".to_owned()
    } else {
        code.trim().to_ascii_uppercase()
    }
}

/// Concrete language codes (excluding `"auto"`) accepted by a backend and optional model.
#[must_use]
pub fn accepted_languages(backend: &str, model_key: Option<&str>) -> Vec<&'static str> {
    if let Some(key) = model_key
        && let Some(model) = find_speech_model(key)
    {
        return model
            .language_codes
            .iter()
            .copied()
            .filter(|c| *c != AUTO_LANGUAGE_CODE)
            .collect();
    }

    match backend {
        "parakeet" => EUROPEAN_LANGUAGES
            .iter()
            .copied()
            .filter(|c| *c != AUTO_LANGUAGE_CODE)
            .collect(),
        "parakeet_unified" | "moonshine" => vec!["en"],
        "nemotron" | "qwen_asr" | "cohere_transcribe" => default_model_for_backend(backend)
            .map(|key| accepted_languages(backend, Some(key)))
            .unwrap_or_default(),
        "local_whisper" => {
            if let Some(key) = model_key
                && find_whisper_model(key).is_some_and(|w| w.english_only)
            {
                return vec!["en"];
            }
            LANGUAGES
                .iter()
                .map(|l| l.code)
                .filter(|c| *c != AUTO_LANGUAGE_CODE)
                .collect()
        }
        "api" | "remote" => LANGUAGES
            .iter()
            .map(|l| l.code)
            .filter(|c| *c != AUTO_LANGUAGE_CODE)
            .collect(),
        _ => vec!["en"],
    }
}

// ---------------------------------------------------------------------------
// Component Descriptors (NeMo-Speech.cpp, transcribe.cpp, ONNX Runtime)
// ---------------------------------------------------------------------------

/// Lifecycle state of an installable native component on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentState {
    #[default]
    NotInstalled,
    External,
    Installed,
    UpdateAvailable,
    Incompatible,
    Broken,
}

impl ComponentState {
    /// Whether the component can currently be loaded and used.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        matches!(
            self,
            Self::External | Self::Installed | Self::UpdateAvailable
        )
    }
}

/// Staged update or removal waiting for the next restart (`a14-staged-component-change`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedChange {
    #[default]
    None,
    Install,
    Removal,
}

/// Pinned archive file for a downloadable native runtime component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ComponentArchive {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size_bytes: u64,
    pub extract: &'static str,
}

/// Platform-specific release descriptor for a downloadable native runtime component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ComponentPlatformEntry {
    pub component_id: &'static str,
    pub display_name: &'static str,
    pub summary: &'static str,
    pub platform: PlatformTag,
    pub version: &'static str,
    pub component_api: u32,
    pub published: bool,
    pub install_bytes: u64,
    pub macos_min: Option<&'static str>,
    pub archives: &'static [ComponentArchive],
}

impl ComponentPlatformEntry {
    /// Whether this entry has production-ready immutable artifacts (matching `catalog.cpp`).
    #[must_use]
    pub fn is_published(&self) -> bool {
        if !self.published || self.install_bytes == 0 || self.archives.is_empty() {
            return false;
        }
        self.archives.iter().all(|a| {
            let sha = a.sha256.to_ascii_lowercase();
            sha.len() == 64
                && sha != PLACEHOLDER_SHA256
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
                && a.url.starts_with("https://")
                && a.size_bytes > 0
        })
    }

    /// Sum of archive download sizes in bytes.
    #[must_use]
    pub fn download_bytes(&self) -> u64 {
        self.archives.iter().map(|a| a.size_bytes).sum()
    }
}

/// Runtime UI descriptor for one component row in Downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub component_id: String,
    pub display_name: String,
    pub summary: String,
    pub state: ComponentState,
    pub installed_version: Option<String>,
    pub available_version: Option<String>,
    pub download_bytes: u64,
    pub install_bytes: u64,
    pub reason: String,
    pub staged: StagedChange,
}

impl ComponentInfo {
    /// Whether the component is usable in the current session.
    #[must_use]
    pub const fn is_usable(&self) -> bool {
        self.state.is_usable()
    }
}

const NEMO_CPU_WIN: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-windows-x86_64-cpu.zip",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-windows-x86_64-cpu.zip",
    sha256: "5e4ea81046012edcd77fd8848de8eefb5a4ba38cc26f52eb544ab184695a75d6",
    size_bytes: 4_730_421,
    extract: "zip",
}];

const NEMO_CPU_LINUX: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-linux-x86_64-cpu.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-linux-x86_64-cpu.tar.gz",
    sha256: "0f74131d631ad2c694cf0ec53490866bb6461147959589a69fb6fc231944065b",
    size_bytes: 4_583_913,
    extract: "nemo-tar",
}];

const NEMO_CPU_MAC_ARM: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-macos-aarch64-cpu.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-macos-aarch64-cpu.tar.gz",
    sha256: "971661d38d4bf97a63c528d13041a964316d25068d8df045e5b4839848092f25",
    size_bytes: 3_299_661,
    extract: "nemo-tar",
}];

const NEMO_CPU_MAC_X64: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-macos-x86_64-cpu.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-macos-x86_64-cpu.tar.gz",
    sha256: "042a4612e07460fab6a39b5d862aa1e39d0ac3eaedfdb979f3f5fc12de510c20",
    size_bytes: 3_618_245,
    extract: "nemo-tar",
}];

const NEMO_CUDA_WIN: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-windows-x86_64-cuda.zip",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-windows-x86_64-cuda.zip",
    sha256: "ba024204e76ca2fa4eefa8787506c3c49e418147f627f60cf9206a582b60089c",
    size_bytes: 106_044_768,
    extract: "zip",
}];

const NEMO_CUDA_LINUX: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-linux-x86_64-cuda.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-linux-x86_64-cuda.tar.gz",
    sha256: "e68628f396489c98fb353e070efaea5bc4977409ae7734fce56c251a79e29147",
    size_bytes: 107_310_946,
    extract: "nemo-tar",
}];

const NEMO_VULKAN_LINUX: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-linux-x86_64-vulkan.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-linux-x86_64-vulkan.tar.gz",
    sha256: "ce7b7c3c8771cb7450b26e6d4bd8fb2c5e35bcd9fe0076387f35052e9b9523ae",
    size_bytes: 18_014_113,
    extract: "nemo-tar",
}];

const NEMO_METAL_MAC: &[ComponentArchive] = &[ComponentArchive {
    name: "nemo-speech-0.1.0-macos-aarch64-metal.tar.gz",
    url: "https://github.com/NVIDIA/NeMo-Speech.cpp/releases/download/v0.1.0/nemo-speech-0.1.0-macos-aarch64-metal.tar.gz",
    sha256: "f1dff4f9dd9c96214f8cb78b982812459132df8a4ad1a42409fd94de4a366244",
    size_bytes: 3_465_028,
    extract: "nemo-tar",
}];

const TRANSCRIBE_WIN: &[ComponentArchive] = &[ComponentArchive {
    name: "transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz",
    url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz",
    sha256: "d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f",
    size_bytes: 18044508,
    extract: "transcribe-tar",
}];

const TRANSCRIBE_LINUX: &[ComponentArchive] = &[ComponentArchive {
    name: "transcribe-native-0.6.0-linux-x86_64-cpu-vulkan.tar.gz",
    url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-linux-x86_64-cpu-vulkan.tar.gz",
    sha256: "6c5825c73f98f7413c66450fabb31e9c3213434f9491356aa78e09ea8964da6d",
    size_bytes: 22614272,
    extract: "transcribe-tar",
}];

/// Built-in pinned component catalog (`NeMo-Speech.cpp`, `transcribe.cpp`, `onnxruntime-cpu`).
pub const COMPONENT_CATALOG: &[ComponentPlatformEntry] = &[
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CPU,
        display_name: "NeMo-Speech.cpp (CPU)",
        summary: "Native CPU runtime for Parakeet and Orukeet models.",
        platform: PlatformTag::WinAmd64,
        version: "0.1.0-py312",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 26_420_434,
        macos_min: None,
        archives: NEMO_CPU_WIN,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CPU,
        display_name: "NeMo-Speech.cpp (CPU)",
        summary: "Native CPU runtime for Parakeet and Orukeet models.",
        platform: PlatformTag::LinuxX86_64,
        version: "0.1.0-linux-cpu",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 12_238_405,
        macos_min: None,
        archives: NEMO_CPU_LINUX,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CPU,
        display_name: "NeMo-Speech.cpp (CPU)",
        summary: "Native CPU runtime for Parakeet and Orukeet models.",
        platform: PlatformTag::DarwinArm64,
        version: "0.1.0-macos-cpu",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 9_520_176,
        macos_min: None,
        archives: NEMO_CPU_MAC_ARM,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CPU,
        display_name: "NeMo-Speech.cpp (CPU)",
        summary: "Native CPU runtime for Parakeet and Orukeet models.",
        platform: PlatformTag::DarwinX86_64,
        version: "0.1.0-macos-x86_64-cpu",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 10_176_142,
        macos_min: None,
        archives: NEMO_CPU_MAC_X64,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CUDA,
        display_name: "NeMo-Speech.cpp (CUDA)",
        summary: "Native NVIDIA CUDA runtime for Parakeet and Orukeet models (Turing and newer).",
        platform: PlatformTag::WinAmd64,
        version: "0.1.0-py312",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 431_677_822,
        macos_min: None,
        archives: NEMO_CUDA_WIN,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_CUDA,
        display_name: "NeMo-Speech.cpp (CUDA)",
        summary: "Native NVIDIA CUDA runtime for Parakeet and Orukeet models (Turing and newer).",
        platform: PlatformTag::LinuxX86_64,
        version: "0.1.0-linux-cuda",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 133_612_434,
        macos_min: None,
        archives: NEMO_CUDA_LINUX,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_VULKAN,
        display_name: "NeMo-Speech.cpp (Vulkan)",
        summary: "Native Vulkan GPU runtime for older NVIDIA cards on Linux.",
        platform: PlatformTag::LinuxX86_64,
        version: "0.1.0-linux-vulkan",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 57_650_736,
        macos_min: None,
        archives: NEMO_VULKAN_LINUX,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_NVIDIA_METAL,
        display_name: "NeMo-Speech.cpp (Metal)",
        summary: "Native Apple Silicon Metal runtime for Parakeet and Orukeet models.",
        platform: PlatformTag::DarwinArm64,
        version: "0.1.0-macos-metal",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 10_333_677,
        macos_min: None,
        archives: NEMO_METAL_MAC,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_TRANSCRIBE,
        display_name: "transcribe.cpp (CPU + Vulkan)",
        summary: "Native GGUF speech runtime powering Parakeet Unified.",
        platform: PlatformTag::WinAmd64,
        version: "0.6.0-py312",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 79462836,
        macos_min: None,
        archives: TRANSCRIBE_WIN,
    },
    ComponentPlatformEntry {
        component_id: component_id::ASR_TRANSCRIBE,
        display_name: "transcribe.cpp (CPU + Vulkan)",
        summary: "Native GGUF speech runtime powering Parakeet Unified.",
        platform: PlatformTag::LinuxX86_64,
        version: "0.6.0-linux",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 67438751,
        macos_min: None,
        archives: TRANSCRIBE_LINUX,
    },
    ComponentPlatformEntry {
        component_id: component_id::ONNXRUNTIME_CPU,
        display_name: "ONNX Runtime (CPU)",
        summary: "Native CPU runtime for on-device speaker identification.",
        platform: PlatformTag::LinuxAarch64,
        version: "1.29.0",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 25_074_795,
        macos_min: None,
        archives: &[ComponentArchive {
            name: "onnxruntime-linux-aarch64-1.29.0.tgz",
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.29.0/onnxruntime-linux-aarch64-1.29.0.tgz",
            sha256: "e1799098ebc054b370f6176a450f158720f297818c613e5dc99b92e2ec82346f",
            size_bytes: 10_027_600,
            extract: "onnxruntime",
        }],
    },
    ComponentPlatformEntry {
        component_id: component_id::ONNXRUNTIME_CPU,
        display_name: "ONNX Runtime (CPU)",
        summary: "Native CPU runtime for on-device speaker identification.",
        platform: PlatformTag::LinuxX86_64,
        version: "1.29.0",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 28_850_363,
        macos_min: None,
        archives: &[ComponentArchive {
            name: "onnxruntime-linux-x64-1.29.0.tgz",
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.29.0/onnxruntime-linux-x64-1.29.0.tgz",
            sha256: "c3fddc4f139a045b0c4902c57410f0694f1c2fdf9b6939fbe38b1aeae7cd14ba",
            size_bytes: 11_082_880,
            extract: "onnxruntime",
        }],
    },
    ComponentPlatformEntry {
        component_id: component_id::ONNXRUNTIME_CPU,
        display_name: "ONNX Runtime (CPU)",
        summary: "Native CPU runtime for on-device speaker identification.",
        platform: PlatformTag::DarwinArm64,
        version: "1.29.0",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 43_522_379,
        macos_min: None,
        archives: &[ComponentArchive {
            name: "onnxruntime-osx-arm64-1.29.0.tgz",
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.29.0/onnxruntime-osx-arm64-1.29.0.tgz",
            sha256: "d0706fc34f315d8c88639d0a8c81f2e09e815f282cabed3493c06a054352cf92",
            size_bytes: 41_578_864,
            extract: "onnxruntime",
        }],
    },
    ComponentPlatformEntry {
        component_id: component_id::ONNXRUNTIME_CPU,
        display_name: "ONNX Runtime (CPU)",
        summary: "Native CPU runtime for on-device speaker identification.",
        platform: PlatformTag::WinAmd64,
        version: "1.29.0",
        component_api: COMPONENT_API_VERSION,
        published: true,
        install_bytes: 16_515_543,
        macos_min: None,
        archives: &[ComponentArchive {
            name: "onnxruntime-win-x64-1.29.0.zip",
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.29.0/onnxruntime-win-x64-1.29.0.zip",
            sha256: "c9b4b7086b529ad814f428c1bad028e20a25d7dc0699836775faace4ab5b78b2",
            size_bytes: 79_645_520,
            extract: "onnxruntime",
        }],
    },
];

/// Look up a component catalog entry for `(component_id, platform)`.
#[must_use]
pub fn find_component_entry(
    component_id: &str,
    platform: PlatformTag,
) -> Option<&'static ComponentPlatformEntry> {
    COMPONENT_CATALOG
        .iter()
        .find(|e| e.component_id == component_id && e.platform == platform)
}

/// Whether `component_id` has a published entry for `platform`.
#[must_use]
pub fn component_is_published(component_id: &str, platform: PlatformTag) -> bool {
    find_component_entry(component_id, platform).is_some_and(ComponentPlatformEntry::is_published)
}

/// Check if a component catalog entry is compatible with `host`.
///
/// Returns `Ok(())` when compatible, or `Err(reason)` with user-facing explanation.
pub fn check_component_compatibility(
    entry: &ComponentPlatformEntry,
    host: &HostCapabilities,
) -> Result<(), String> {
    if entry.component_api != COMPONENT_API_VERSION {
        return Err(format!(
            "Built for a different version of {} (component API {}, this app uses {})",
            AppIdentity::openwhisper().product,
            entry.component_api,
            COMPONENT_API_VERSION
        ));
    }
    if host.platform != Some(entry.platform) {
        return Err(format!(
            "Built for {}, which this app cannot use",
            entry.platform.as_str()
        ));
    }
    if let Some(min_ver) = entry.macos_min
        && let Some(req) = parse_dotted_version(min_ver)
        && let Some(actual) = &host.macos_version
        && actual < &req
    {
        return Err(format!("Requires macOS {min_ver} or later"));
    }
    Ok(())
}

/// List published, installable component IDs for `host` in display order.
#[must_use]
pub fn available_component_ids(host: &HostCapabilities) -> Vec<&'static str> {
    let Some(platform) = host.platform else {
        return Vec::new();
    };
    let mut candidates: Vec<&'static str> = match platform {
        PlatformTag::WinAmd64 => vec![
            component_id::ASR_NVIDIA_CPU,
            component_id::ASR_NVIDIA_CUDA,
            component_id::ASR_NVIDIA_VULKAN,
            component_id::ASR_NVIDIA_METAL,
            component_id::ASR_TRANSCRIBE,
        ],
        PlatformTag::LinuxX86_64 => {
            let mut list = vec![
                component_id::ASR_NVIDIA_CPU,
                component_id::ASR_NVIDIA_CUDA,
                component_id::ASR_TRANSCRIBE,
            ];
            if host.is_installed(component_id::ASR_NVIDIA_VULKAN)
                || nvidia_gpu_runtime(host) == component_id::ASR_NVIDIA_VULKAN
            {
                list.push(component_id::ASR_NVIDIA_VULKAN);
            }
            list
        }
        PlatformTag::DarwinArm64 => {
            vec![component_id::ASR_NVIDIA_CPU, component_id::ASR_NVIDIA_METAL]
        }
        PlatformTag::DarwinX86_64 => vec![component_id::ASR_NVIDIA_CPU],
        PlatformTag::LinuxAarch64 => Vec::new(),
    };

    candidates.push(component_id::ONNXRUNTIME_CPU);
    candidates.retain(|id| {
        find_component_entry(id, platform).is_some_and(|entry| {
            entry.is_published() && check_component_compatibility(entry, host).is_ok()
        })
    });
    candidates
}

// ---------------------------------------------------------------------------
// Engine & Runtime Resolution Rules
// ---------------------------------------------------------------------------

/// NVIDIA GPU runtime selected for `host`: Vulkan on Linux for pre-Turing cards, else CUDA.
#[must_use]
pub fn nvidia_gpu_runtime(host: &HostCapabilities) -> &'static str {
    let capability = host
        .nvidia_gpu
        .as_ref()
        .and_then(|gpu| gpu.compute_capability);
    if let Some(cap) = capability
        && cap < CUDA_MIN_COMPUTE_CAPABILITY
        && host
            .platform
            .is_some_and(|tag| component_is_published(component_id::ASR_NVIDIA_VULKAN, tag))
    {
        return component_id::ASR_NVIDIA_VULKAN;
    }
    component_id::ASR_NVIDIA_CUDA
}

/// Runtime component ID required for `(backend, device)` on `host`.
#[must_use]
pub fn runtime_id_for(backend: &str, device: &str, host: &HostCapabilities) -> &'static str {
    match backend {
        "parakeet_mlx" => component_id::ASR_PARAKEET_MLX,
        _ if uses_transcribe_cpp(backend) => component_id::ASR_TRANSCRIBE,
        _ => {
            if device != "cpu" && host.is_apple_silicon() {
                component_id::ASR_NVIDIA_METAL
            } else if device == "cuda" {
                nvidia_gpu_runtime(host)
            } else {
                component_id::ASR_NVIDIA_CPU
            }
        }
    }
}

/// Device chosen by `"auto"` before installation fallback checks.
#[must_use]
pub fn auto_device(backend: &str, host: &HostCapabilities) -> &'static str {
    let is_nvidia_backend = matches!(backend, "parakeet" | "nemotron");
    if host.is_apple_silicon() && is_nvidia_backend {
        return "metal";
    }
    if host.nvidia_gpu.is_some() {
        return "cuda";
    }
    if is_nvidia_backend && runtime_id_for(backend, "cuda", host) == component_id::ASR_NVIDIA_VULKAN
    {
        return "cuda";
    }
    "cpu"
}

/// Result of resolving `(backend, requested_device)` against `host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRuntime {
    pub component_id: String,
    pub device: String,
    pub gpu_index: i32,
    /// `true` when `requested == "auto"` fell back from GPU to CPU because GPU runtime is absent.
    pub fell_back_to_cpu: bool,
}

/// Resolve `(component_id, device)` for a backend and requested device (`"auto"`, `"cpu"`, `"cuda"`).
///
/// Mirrors `docs/port/differences.md` (`a14-auto-device-fallback`):
/// - `"auto"` falls back to the CPU runtime when the GPU runtime is not installed.
/// - Explicit `"cuda"` NEVER silently falls back to CPU.
pub fn resolve_runtime(
    backend: &str,
    requested_device: &str,
    host: &HostCapabilities,
) -> CoreResult<ResolvedRuntime> {
    if backend == "parakeet_mlx" {
        if requested_device != "auto" && requested_device != "cpu" {
            return Err(CoreError::UnsupportedDevice {
                backend: backend.to_owned(),
                device: requested_device.to_owned(),
                reason: "Parakeet MLX supports Auto (Apple GPU) or CPU, not CUDA.".to_owned(),
            });
        }
        let dev = if requested_device == "cpu" {
            "cpu"
        } else {
            "metal"
        };
        return Ok(ResolvedRuntime {
            component_id: component_id::ASR_PARAKEET_MLX.to_owned(),
            device: dev.to_owned(),
            gpu_index: if dev == "cpu" { -1 } else { 0 },
            fell_back_to_cpu: false,
        });
    }

    if uses_transcribe_cpp(backend) {
        let gpu_index = if requested_device == "cpu" { -1 } else { 0 };
        return Ok(ResolvedRuntime {
            component_id: component_id::ASR_TRANSCRIBE.to_owned(),
            device: requested_device.to_owned(),
            gpu_index,
            fell_back_to_cpu: false,
        });
    }

    let is_nvidia_backend = matches!(backend, "parakeet" | "nemotron");

    if is_nvidia_backend && host.is_apple_silicon() {
        if requested_device == "cpu" {
            return Ok(ResolvedRuntime {
                component_id: component_id::ASR_NVIDIA_CPU.to_owned(),
                device: "cpu".to_owned(),
                gpu_index: -1,
                fell_back_to_cpu: false,
            });
        }
        if requested_device == "auto"
            && host.is_installed(component_id::ASR_NVIDIA_CPU)
            && !host.is_installed(component_id::ASR_NVIDIA_METAL)
        {
            return Ok(ResolvedRuntime {
                component_id: component_id::ASR_NVIDIA_CPU.to_owned(),
                device: "cpu".to_owned(),
                gpu_index: -1,
                fell_back_to_cpu: true,
            });
        }
        return Ok(ResolvedRuntime {
            component_id: component_id::ASR_NVIDIA_METAL.to_owned(),
            device: "metal".to_owned(),
            gpu_index: 0,
            fell_back_to_cpu: false,
        });
    }

    let initial_device = if requested_device == "auto" {
        auto_device(backend, host)
    } else {
        requested_device
    };
    let initial_component = runtime_id_for(backend, initial_device, host);

    if requested_device == "auto"
        && initial_device != "cpu"
        && !host.is_installed(initial_component)
        && is_nvidia_backend
    {
        return Ok(ResolvedRuntime {
            component_id: component_id::ASR_NVIDIA_CPU.to_owned(),
            device: "cpu".to_owned(),
            gpu_index: -1,
            fell_back_to_cpu: true,
        });
    }

    Ok(ResolvedRuntime {
        component_id: initial_component.to_owned(),
        device: initial_device.to_owned(),
        gpu_index: if initial_device == "cpu" { -1 } else { 0 },
        fell_back_to_cpu: false,
    })
}

/// Return the installable runtime component ID required for `model_key` under `settings` and `host`,
/// or `None` if already installed, not a local speech model, unpublished, or incompatible
/// (`services/local_asr/catalog.py::missing_runtime`, A14-26).
#[must_use]
pub fn missing_runtime(
    model_key: &str,
    settings: &AppSettings,
    host: &HostCapabilities,
) -> Option<&'static str> {
    let model = find_speech_model(model_key)?;
    let requested = selected_device_for_backend(settings, model.backend);
    let resolved = resolve_runtime(model.backend, &requested, host).ok()?;
    if host.is_installed(&resolved.component_id) {
        return None;
    }
    let platform = host.platform?;
    let entry = find_component_entry(&resolved.component_id, platform)?;
    if !entry.is_published() || check_component_compatibility(entry, host).is_err() {
        return None;
    }
    Some(entry.component_id)
}

/// Match the speech worker's explicit hardware choices and installed-runtime
/// priority. Auto can reuse a working runtime from outside the component store.
#[must_use]
pub fn runtime_for_download(
    backend: &str,
    settings: &AppSettings,
    host: &HostCapabilities,
) -> &'static str {
    use component_id::*;
    if uses_transcribe_cpp(backend) {
        return ASR_TRANSCRIBE;
    }
    match selected_device_for_backend(settings, backend).as_str() {
        "cpu" => ASR_NVIDIA_CPU,
        "cuda" => ASR_NVIDIA_CUDA,
        "vulkan" => ASR_NVIDIA_VULKAN,
        "metal" => ASR_NVIDIA_METAL,
        _ => [
            ASR_NVIDIA_CUDA,
            ASR_NVIDIA_VULKAN,
            ASR_NVIDIA_METAL,
            ASR_NVIDIA_CPU,
        ]
        .into_iter()
        .find(|id| host.is_installed(id))
        .unwrap_or_else(|| runtime_id_for(backend, "auto", host)),
    }
}

/// An install can complete after the user selects another engine. Fetch-only
/// downloads must never replace that selection or reconnect a remote engine.
#[must_use]
pub fn serves_selected_speech(settings: &AppSettings, component: &str) -> bool {
    use component_id::*;
    let backend = &settings.speech.selected_model;
    if !is_local_backend(backend) {
        return false;
    }
    if selected_model_for_backend(settings, backend).is_ok_and(|key| key == component) {
        return true;
    }
    if uses_transcribe_cpp(backend) {
        return component == ASR_TRANSCRIBE;
    }
    if selected_device_for_backend(settings, backend) == "auto" {
        return matches!(
            component,
            ASR_NVIDIA_CPU | ASR_NVIDIA_CUDA | ASR_NVIDIA_VULKAN | ASR_NVIDIA_METAL
        );
    }
    runtime_for_download(backend, settings, &HostCapabilities::default()) == component
}

/// First-use GPU runtime offer for `model_key` (`services/local_asr/catalog.py::gpu_runtime_offer`,
/// A14-26).
///
/// Offers a GPU runtime only when:
/// - `model_key` belongs to `"parakeet"` or `"nemotron"`,
/// - the host is not Apple Silicon,
/// - the selected device for that backend is `"auto"`,
/// - `asr-nvidia-cpu` is not yet installed,
/// - an NVIDIA GPU is detected and `"auto"` would select `"cuda"`,
/// - for Vulkan (`asr-nvidia-vulkan`), `vulkan_loader_present` is `true`,
/// - for CUDA (`asr-nvidia-cuda`), compute capability is known and `>= (7, 5)`,
/// - the offered runtime is not already installed, is published for the host platform, and is compatible.
#[must_use]
pub fn gpu_runtime_offer(
    model_key: &str,
    settings: &AppSettings,
    host: &HostCapabilities,
    vulkan_loader_present: bool,
) -> Option<&'static str> {
    let model = find_speech_model(model_key)?;
    if !matches!(model.backend, "parakeet" | "nemotron") {
        return None;
    }
    if host.is_apple_silicon() {
        return None;
    }
    if selected_device_for_backend(settings, model.backend) != "auto" {
        return None;
    }
    if host.is_installed(component_id::ASR_NVIDIA_CPU) {
        return None;
    }
    let gpu = host.nvidia_gpu.as_ref()?;
    if auto_device(model.backend, host) != "cuda" {
        return None;
    }
    let runtime = nvidia_gpu_runtime(host);
    if runtime == component_id::ASR_NVIDIA_VULKAN {
        if !vulkan_loader_present {
            return None;
        }
    } else if !gpu
        .compute_capability
        .is_some_and(|cap| cap >= CUDA_MIN_COMPUTE_CAPABILITY)
    {
        return None;
    }
    if host.is_installed(runtime) {
        return None;
    }
    let platform = host.platform?;
    let entry = find_component_entry(runtime, platform)?;
    if !entry.is_published() || check_component_compatibility(entry, host).is_err() {
        return None;
    }
    Some(entry.component_id)
}

// ---------------------------------------------------------------------------
// Local ASR Model Cache Verification (services/local_asr/cache.py)
// ---------------------------------------------------------------------------

/// Owned pinned file specification for speech model cache verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCacheFileSpec {
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Owned pinned model specification matching `services/local_asr/models.json` & `installed.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCacheSpec {
    pub repo: String,
    pub revision: String,
    pub files: Vec<ModelCacheFileSpec>,
}

impl ModelCacheSpec {
    /// Build a [`ModelCacheSpec`] from a built-in [`SpeechModelDescriptor`].
    #[must_use]
    pub fn from_descriptor(desc: &SpeechModelDescriptor) -> Self {
        Self {
            repo: desc.repo.to_owned(),
            revision: desc.revision.to_owned(),
            files: desc
                .artifacts
                .iter()
                .map(|a| ModelCacheFileSpec {
                    name: a.name.to_owned(),
                    url: a.url.to_owned(),
                    sha256: a.sha256.to_owned(),
                    size_bytes: a.size_bytes,
                })
                .collect(),
        }
    }
}

/// Python-compatible JSON equality where integer and equivalent finite float numbers compare equal
/// (e.g. `14 == 14.0`), while object key sets must match with no missing or extra keys.
fn json_values_equal_python(lhs: &serde_json::Value, rhs: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (lhs, rhs) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => {
            if a == b {
                return true;
            }
            if let (Some(u), Some(f)) = (a.as_u64(), b.as_f64()) {
                return f.is_finite() && f >= 0.0 && f.fract() == 0.0 && (f as u64) == u;
            }
            if let (Some(f), Some(u)) = (a.as_f64(), b.as_u64()) {
                return f.is_finite() && f >= 0.0 && f.fract() == 0.0 && (f as u64) == u;
            }
            if let (Some(i), Some(f)) = (a.as_i64(), b.as_f64()) {
                return f.is_finite() && f.fract() == 0.0 && (f as i64) == i;
            }
            if let (Some(f), Some(i)) = (a.as_f64(), b.as_i64()) {
                return f.is_finite() && f.fract() == 0.0 && (f as i64) == i;
            }
            false
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| json_values_equal_python(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| json_values_equal_python(v, bv)))
        }
        _ => false,
    }
}

/// Pure check matching `services/local_asr/cache.py::is_cached` (A14-29):
/// returns `true` iff `installed_json` parses equal to `spec` (key-order independent, no extra
/// keys, numeric equality `14 == 14.0`) AND every pinned file in `spec.files` is present in
/// `file_sizes` with the exact `size_bytes`. Extra files in the folder are ignored.
#[must_use]
pub fn is_cached(
    installed_json: Option<&str>,
    file_sizes: &std::collections::BTreeMap<String, u64>,
    spec: &ModelCacheSpec,
) -> bool {
    let Some(raw) = installed_json else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    let Ok(expected) = serde_json::to_value(spec) else {
        return false;
    };
    if !json_values_equal_python(&parsed, &expected) {
        return false;
    }
    spec.files
        .iter()
        .all(|file| file_sizes.get(&file.name).copied() == Some(file.size_bytes))
}

/// Filesystem convenience wrapper around [`is_cached`] for a model cache folder containing
/// `installed.json` and pinned artifact files.
#[must_use]
pub fn is_cached_in_dir(model_dir: &std::path::Path, spec: &ModelCacheSpec) -> bool {
    let installed_path = model_dir.join("installed.json");
    let Ok(installed_text) = std::fs::read_to_string(&installed_path) else {
        return false;
    };
    let mut sizes = std::collections::BTreeMap::new();
    for file in &spec.files {
        let path = model_dir.join(&file.name);
        if let Ok(meta) = std::fs::metadata(&path)
            && meta.is_file()
        {
            sizes.insert(file.name.clone(), meta.len());
        }
    }
    is_cached(Some(&installed_text), &sizes, spec)
}

/// Which dependency is missing when resolving a local speech engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineMissing {
    #[default]
    None,
    RuntimeMissing,
    ModelMissing,
}

/// Full resolution outcome for a local speech engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedEngine {
    pub backend: String,
    pub model_key: String,
    pub model_label: String,
    pub device: String,
    pub requested_device: String,
    pub gpu_index: i32,
    pub runtime_id: String,
    pub fell_back_to_cpu: bool,
    pub missing_state: EngineMissing,
    pub missing_message: Option<String>,
}

impl ResolvedEngine {
    /// Returns `true` when both runtime and model are ready to load.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        self.missing_state == EngineMissing::None && self.missing_message.is_none()
    }
}

/// Resolve the active local speech engine from settings and host capabilities.
///
/// Implements `docs/port/differences.md` (`a14-auto-device-fallback` and
/// `a14-runtime-folder-checked`).
pub fn resolve_local_engine(
    settings: &AppSettings,
    host: &HostCapabilities,
    model_files_present: bool,
) -> CoreResult<ResolvedEngine> {
    let backend = match settings.speech.selected_model.as_str() {
        chosen if is_local_backend(chosen) => chosen,
        _ => "parakeet",
    };
    let backend_label = SpeechBackendKind::from_id(backend)
        .map(SpeechBackendKind::label)
        .unwrap_or("Parakeet");
    let model_key = selected_model_for_backend(settings, backend)?;
    let model_label = find_speech_model(&model_key)
        .map(|m| m.label.to_owned())
        .or_else(|| crate::custom_speech::find(settings, &model_key).map(|m| m.label))
        .unwrap_or_else(|| model_key.clone());
    let requested_device = selected_device_for_backend(settings, backend);

    let custom_dir = if backend == "parakeet" {
        settings.speech.runtime_dir.trim()
    } else {
        ""
    };
    let overridden = !custom_dir.is_empty();

    // When custom_dir is set, compute effective host installation view for NeMo components.
    let mut effective_host = host.clone();
    if overridden {
        effective_host
            .installed_components
            .remove(component_id::ASR_NVIDIA_CPU);
        effective_host
            .installed_components
            .remove(component_id::ASR_NVIDIA_CUDA);
        effective_host
            .installed_components
            .remove(component_id::ASR_NVIDIA_VULKAN);
        effective_host
            .installed_components
            .remove(component_id::ASR_NVIDIA_METAL);
        if host.custom_runtime_dir_has_library == Some(true) {
            effective_host
                .installed_components
                .insert(component_id::ASR_NVIDIA_CPU.to_owned());
            if host.custom_runtime_dir_has_gpu == Some(true) {
                effective_host
                    .installed_components
                    .insert(component_id::ASR_NVIDIA_CUDA.to_owned());
                effective_host
                    .installed_components
                    .insert(component_id::ASR_NVIDIA_VULKAN.to_owned());
                effective_host
                    .installed_components
                    .insert(component_id::ASR_NVIDIA_METAL.to_owned());
            }
        }
    }

    let resolved_rt = if backend == "parakeet" && settings.speech.speech_runtime == "cpu" {
        ResolvedRuntime {
            component_id: component_id::ASR_NVIDIA_CPU.to_owned(),
            device: "cpu".to_owned(),
            gpu_index: -1,
            fell_back_to_cpu: false,
        }
    } else if backend == "parakeet" && settings.speech.speech_runtime == "cuda" {
        let dev = if requested_device == "cpu" {
            "cpu"
        } else if effective_host.is_apple_silicon() {
            "metal"
        } else {
            "cuda"
        };
        ResolvedRuntime {
            component_id: runtime_id_for(backend, "cuda", &effective_host).to_owned(),
            device: dev.to_owned(),
            gpu_index: if dev == "cpu" { -1 } else { 0 },
            fell_back_to_cpu: false,
        }
    } else {
        resolve_runtime(backend, &requested_device, &effective_host)?
    };

    let mut result = ResolvedEngine {
        backend: backend.to_owned(),
        model_key,
        model_label: model_label.clone(),
        device: resolved_rt.device.clone(),
        requested_device,
        gpu_index: resolved_rt.gpu_index,
        runtime_id: resolved_rt.component_id.clone(),
        fell_back_to_cpu: resolved_rt.fell_back_to_cpu,
        missing_state: EngineMissing::None,
        missing_message: None,
    };

    let runtime_installed = effective_host.is_installed(&result.runtime_id);
    if overridden && !runtime_installed {
        result.missing_state = EngineMissing::RuntimeMissing;
        if host.custom_runtime_dir_has_library == Some(true) {
            result.missing_message = Some(format!(
                "{custom_dir} holds a CPU build of NeMo-Speech.cpp, so {backend_label} can't use the GPU with it."
            ));
        } else {
            result.missing_message = Some(format!(
                "No speech runtime in {custom_dir}: runtime library was not found."
            ));
        }
        return Ok(result);
    }

    if !runtime_installed {
        result.missing_state = EngineMissing::RuntimeMissing;
        let entry = host
            .platform
            .and_then(|tag| find_component_entry(&result.runtime_id, tag));
        match entry {
            None => {
                result.runtime_id.clear();
                result.missing_message = Some(format!(
                    "{backend_label}'s {} runtime is not available on this platform.",
                    result.device.to_ascii_uppercase()
                ));
            }
            Some(entry) => {
                if let Err(reason) = check_component_compatibility(entry, host) {
                    result.runtime_id.clear();
                    result.missing_message = Some(format!(
                        "{backend_label} is not available on this computer. {reason}."
                    ));
                } else {
                    let kind = if uses_transcribe_cpp(backend) {
                        "transcribe.cpp"
                    } else if matches!(result.device.as_str(), "cuda" | "metal" | "mps") {
                        "GPU"
                    } else {
                        "CPU"
                    };
                    result.missing_message = Some(format!(
                        "Install {backend_label}'s {kind} runtime in Downloads."
                    ));
                }
            }
        }
        return Ok(result);
    }

    if !model_files_present {
        result.missing_state = EngineMissing::ModelMissing;
        result.missing_message = Some(format!("Download {model_label} in Downloads."));
    }

    Ok(result)
}

/// Resolved speech source for Meeting Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedMeetingSpeech {
    pub source: MeetingAsrSource,
    pub model_key: String,
    pub remote_host_fingerprint: Option<String>,
}

/// Resolve Meeting Mode speech source per `docs/port/differences.md`
/// (`a10-meeting-speech-stays-local`).
///
/// Remote dictation NEVER implicitly routes meeting audio to a paired computer: a meeting
/// only uses `MeetingAsrSource::Remote` when `meeting_speech_separate` is enabled,
/// `meeting_asr_source == Remote`, and a confirmed `meeting_remote_fingerprint` is present.
#[must_use]
pub fn resolve_meeting_speech(settings: &AppSettings) -> ResolvedMeetingSpeech {
    let remote_fp = settings.meetings.meeting_remote_fingerprint.trim();
    if settings.meetings.meeting_speech_separate
        && settings.meetings.meeting_asr_source == MeetingAsrSource::Remote
        && !remote_fp.is_empty()
    {
        return ResolvedMeetingSpeech {
            source: MeetingAsrSource::Remote,
            model_key: settings.meetings.meeting_asr_model.clone(),
            remote_host_fingerprint: Some(remote_fp.to_owned()),
        };
    }

    let model_key = if settings.meetings.meeting_speech_separate
        && !settings.meetings.meeting_asr_model.trim().is_empty()
    {
        settings.meetings.meeting_asr_model.trim().to_owned()
    } else {
        // Remote dictation does not change the local model for meetings.
        let local = if settings.speech.selected_model == "remote" {
            settings
                .remote
                .remote_route_previous
                .get("dictation")
                .and_then(serde_json::Value::as_str)
        } else {
            Some(settings.speech.selected_model.as_str())
        };
        let backend = local
            .filter(|key| is_local_backend(key))
            .unwrap_or("parakeet");
        let selected = selected_model_for_backend(settings, backend)
            .unwrap_or_else(|_| "parakeet-v3".to_owned());
        if meeting_capable(settings, &selected) {
            selected
        } else {
            // Python's automatic local meeting model when dictation cannot handle meetings.
            default_model_for_backend("local_whisper")
                .unwrap_or("parakeet-v3")
                .to_owned()
        }
    };

    ResolvedMeetingSpeech {
        source: MeetingAsrSource::Local,
        model_key,
        remote_host_fingerprint: None,
    }
}

fn meeting_capable(settings: &AppSettings, key: &str) -> bool {
    if let Some(custom) = crate::custom_speech::find(settings, key) {
        return custom.supports_meetings();
    }
    find_speech_model(key).is_some_and(|m| m.meeting_supported)
}

/// Which engine setup must check. A stale host choice must not silently
/// select a different computer or enable an audio-only fallback.
#[derive(Debug, PartialEq, Eq)]
pub enum MeetingSpeechPlan {
    Paired,
    Loaded,
    Local {
        model: String,
        runtime: &'static str,
    },
}

pub fn meeting_speech_plan(
    settings: &AppSettings,
    loaded: Option<&str>,
) -> Result<MeetingSpeechPlan, String> {
    use component_id::*;
    let m = &settings.meetings;
    if m.meeting_speech_separate && m.meeting_asr_source == MeetingAsrSource::Remote {
        return if settings.meeting_on_host() {
            Ok(MeetingSpeechPlan::Paired)
        } else {
            Err(
                "Select the paired computer again in Remote engine before starting a meeting."
                    .into(),
            )
        };
    }
    let chosen = resolve_meeting_speech(settings);
    if !meeting_capable(settings, &chosen.model_key) {
        return Err("The saved model is unavailable for meetings. Choose a meeting model.".into());
    }
    if loaded.is_some_and(|key| {
        key == chosen.model_key
            || ((!m.meeting_speech_separate || m.meeting_asr_model.trim().is_empty())
                && meeting_capable(settings, key))
    }) {
        return Ok(MeetingSpeechPlan::Loaded);
    }
    let model = crate::custom_speech::descriptor(settings, &chosen.model_key)
        .ok_or_else(|| "Choose an available speech model in Meeting settings.".to_owned())?;
    let runtime = if uses_transcribe_cpp(model.backend) {
        ASR_TRANSCRIBE
    } else {
        match selected_device_for_backend(settings, model.backend).as_str() {
            "cuda" => ASR_NVIDIA_CUDA,
            "vulkan" => ASR_NVIDIA_VULKAN,
            "metal" => ASR_NVIDIA_METAL,
            _ => ASR_NVIDIA_CPU,
        }
    };
    Ok(MeetingSpeechPlan::Local {
        model: chosen.model_key,
        runtime,
    })
}

fn parse_dotted_version(text: &str) -> Option<Vec<u32>> {
    let mut parts = Vec::new();
    for piece in text.split('.') {
        if piece.is_empty() || !piece.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(piece.parse().ok()?);
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win_host_with_gpu(cc: (u32, u32), installed: &[&str]) -> HostCapabilities {
        HostCapabilities {
            platform: Some(PlatformTag::WinAmd64),
            installed_components: installed.iter().map(|s| (*s).to_owned()).collect(),
            nvidia_gpu: Some(NvidiaGpuInfo {
                name: "Test GPU".to_owned(),
                compute_capability: Some(cc),
            }),
            ..HostCapabilities::default()
        }
    }

    #[test]
    fn auto_falls_back_to_cpu_when_gpu_runtime_not_installed_but_explicit_cuda_does_not() {
        let host = win_host_with_gpu((8, 6), &[component_id::ASR_NVIDIA_CPU]);

        let auto_rt = resolve_runtime("parakeet", "auto", &host).expect("resolve auto");
        assert_eq!(auto_rt.component_id, component_id::ASR_NVIDIA_CPU);
        assert_eq!(auto_rt.device, "cpu");
        assert!(auto_rt.fell_back_to_cpu);

        let cuda_rt = resolve_runtime("parakeet", "cuda", &host).expect("resolve cuda");
        assert_eq!(cuda_rt.component_id, component_id::ASR_NVIDIA_CUDA);
        assert_eq!(cuda_rt.device, "cuda");
        assert!(!cuda_rt.fell_back_to_cpu);
    }

    #[test]
    fn older_linux_nvidia_gpu_selects_vulkan_runtime() {
        let host = HostCapabilities {
            platform: Some(PlatformTag::LinuxX86_64),
            installed_components: [component_id::ASR_NVIDIA_VULKAN.to_owned()]
                .into_iter()
                .collect(),
            nvidia_gpu: Some(NvidiaGpuInfo {
                name: "GTX 1080".to_owned(),
                compute_capability: Some((6, 1)),
            }),
            ..HostCapabilities::default()
        };
        assert_eq!(nvidia_gpu_runtime(&host), component_id::ASR_NVIDIA_VULKAN);
        let rt = resolve_runtime("parakeet", "auto", &host).expect("resolve vulkan");
        assert_eq!(rt.component_id, component_id::ASR_NVIDIA_VULKAN);
        assert_eq!(rt.device, "cuda");
    }

    #[test]
    fn custom_runtime_dir_reports_missing_library_and_cpu_only_refusal() {
        let mut settings = AppSettings::default();
        settings.speech.runtime_dir = r"C:\custom-nemo".to_owned();
        settings
            .speech
            .local_asr_devices
            .insert("parakeet".to_owned(), "cuda".to_owned());

        let missing_lib = HostCapabilities {
            platform: Some(PlatformTag::WinAmd64),
            custom_runtime_dir_has_library: Some(false),
            custom_runtime_dir_has_gpu: Some(false),
            ..HostCapabilities::default()
        };
        let res = resolve_local_engine(&settings, &missing_lib, true).expect("resolve");
        assert_eq!(res.missing_state, EngineMissing::RuntimeMissing);
        assert!(
            res.missing_message
                .as_deref()
                .unwrap()
                .contains("No speech runtime")
        );

        let cpu_only = HostCapabilities {
            platform: Some(PlatformTag::WinAmd64),
            custom_runtime_dir_has_library: Some(true),
            custom_runtime_dir_has_gpu: Some(false),
            ..HostCapabilities::default()
        };
        let res_cuda = resolve_local_engine(&settings, &cpu_only, true).expect("resolve");
        assert_eq!(res_cuda.missing_state, EngineMissing::RuntimeMissing);
        assert!(
            res_cuda
                .missing_message
                .as_deref()
                .unwrap()
                .contains("holds a CPU build of NeMo-Speech.cpp")
        );

        settings
            .speech
            .local_asr_devices
            .insert("parakeet".to_owned(), "auto".to_owned());
        let res_auto = resolve_local_engine(&settings, &cpu_only, true).expect("resolve");
        assert!(res_auto.is_usable());
        assert_eq!(res_auto.device, "cpu");
    }

    #[test]
    fn meeting_speech_stays_local_even_when_dictation_is_remote() {
        let mut settings = AppSettings::default();
        settings.speech.selected_model = "remote".to_owned();
        let resolved = resolve_meeting_speech(&settings);
        assert_eq!(resolved.source, MeetingAsrSource::Local);
        assert_eq!(resolved.model_key, "parakeet-v3");

        // Only switches to remote when separate + remote + confirmed fingerprint
        settings.meetings.meeting_speech_separate = true;
        settings.meetings.meeting_asr_source = MeetingAsrSource::Remote;
        assert_eq!(
            resolve_meeting_speech(&settings).source,
            MeetingAsrSource::Local
        );

        settings.meetings.meeting_remote_fingerprint = "fp-1234".to_owned();
        let remote = resolve_meeting_speech(&settings);
        assert_eq!(remote.source, MeetingAsrSource::Remote);
        assert_eq!(remote.remote_host_fingerprint.as_deref(), Some("fp-1234"));
    }

    #[test]
    fn unsupported_dictation_models_use_a_local_fallback_for_meetings_only() {
        let mut settings = AppSettings::default();
        let dictation = SPEECH_MODELS.iter().find(|m| !m.meeting_supported).unwrap();
        settings.speech.selected_model = dictation.backend.into();
        settings
            .speech
            .local_asr_models
            .insert(dictation.backend.into(), dictation.key.into());
        let fallback = resolve_meeting_speech(&settings).model_key;
        assert_eq!(
            fallback,
            default_model_for_backend("local_whisper").unwrap()
        );
        assert_eq!(
            meeting_speech_plan(&settings, Some(dictation.key)),
            Ok(MeetingSpeechPlan::Local {
                model: fallback,
                runtime: component_id::ASR_TRANSCRIBE
            })
        );
        assert_eq!(
            selected_model_for_backend(&settings, dictation.backend).unwrap(),
            dictation.key
        );
        settings.meetings.meeting_speech_separate = true;
        settings.meetings.meeting_asr_model = dictation.key.into();
        assert!(meeting_speech_plan(&settings, Some(dictation.key)).is_err());
    }

    #[test]
    fn setup_checks_the_actual_meeting_route_and_its_runtime() {
        use MeetingSpeechPlan::*;
        let mut s = AppSettings::default();
        assert_eq!(meeting_speech_plan(&s, Some("parakeet-v3")), Ok(Loaded));
        s.meetings.meeting_speech_separate = true;
        s.meetings.meeting_asr_model = "parakeet-v3".into();
        s.speech
            .local_asr_devices
            .insert("parakeet".into(), "cpu".into());
        assert_eq!(
            meeting_speech_plan(&s, Some("loaded")),
            Ok(Local {
                model: "parakeet-v3".into(),
                runtime: component_id::ASR_NVIDIA_CPU
            })
        );
        let transcribe = SPEECH_MODELS
            .iter()
            .find(|m| uses_transcribe_cpp(m.backend))
            .unwrap();
        s.meetings.meeting_asr_model = transcribe.key.into();
        assert_eq!(
            meeting_speech_plan(&s, None),
            Ok(Local {
                model: transcribe.key.into(),
                runtime: component_id::ASR_TRANSCRIBE
            })
        );
        s.meetings.meeting_asr_source = MeetingAsrSource::Remote;
        s.meetings.meeting_remote_fingerprint = "old".into();
        s.remote.remote_engine_client =
            Some([("fingerprint".into(), serde_json::json!("current"))].into());
        assert!(meeting_speech_plan(&s, Some("loaded")).is_err());
        s.pin_meeting_host();
        assert_eq!(meeting_speech_plan(&s, Some("loaded")), Ok(Paired));
    }

    #[test]
    fn language_catalog_and_cloud_endpoints_complete() {
        assert_eq!(LANGUAGES.len(), 29);
        assert_eq!(language_label("auto"), "Detect automatically");
        assert_eq!(language_label("en"), "English");
        assert_eq!(language_short_label("auto"), "AUTO");
        assert_eq!(language_short_label("ja"), "JA");
        assert_eq!(accepted_languages("parakeet_unified", None), vec!["en"]);
        assert!(find_cloud_endpoint("openai").is_some());
        assert!(find_cloud_endpoint("groq").is_some());
        assert!(component_is_published(
            component_id::ONNXRUNTIME_CPU,
            PlatformTag::WinAmd64
        ));
        assert!(component_is_published(
            component_id::ASR_NVIDIA_CPU,
            PlatformTag::WinAmd64
        ));
    }

    #[test]
    fn apple_silicon_and_parakeet_unified_resolution_rules() {
        let mac_cpu_only = HostCapabilities {
            platform: Some(PlatformTag::DarwinArm64),
            installed_components: [component_id::ASR_NVIDIA_CPU.to_owned()]
                .into_iter()
                .collect(),
            ..HostCapabilities::default()
        };
        let rt_auto = resolve_runtime("parakeet", "auto", &mac_cpu_only).expect("mac auto");
        assert_eq!(rt_auto.component_id, component_id::ASR_NVIDIA_CPU);
        assert_eq!(rt_auto.device, "cpu");
        assert!(rt_auto.fell_back_to_cpu);

        let rt_gpu = resolve_runtime("parakeet", "cuda", &mac_cpu_only).expect("mac gpu");
        assert_eq!(rt_gpu.component_id, component_id::ASR_NVIDIA_METAL);
        assert_eq!(rt_gpu.device, "metal");

        assert!(matches!(
            resolve_runtime("parakeet_mlx", "cuda", &mac_cpu_only),
            Err(CoreError::UnsupportedDevice { .. })
        ));

        let win_unified = HostCapabilities {
            platform: Some(PlatformTag::WinAmd64),
            installed_components: [component_id::ASR_TRANSCRIBE.to_owned()]
                .into_iter()
                .collect(),
            ..HostCapabilities::default()
        };
        let mut settings = AppSettings::default();
        settings.speech.selected_model = "parakeet_unified".to_owned();
        let resolved = resolve_local_engine(&settings, &win_unified, true).expect("unified");
        assert!(resolved.is_usable());
        assert_eq!(resolved.runtime_id, component_id::ASR_TRANSCRIBE);
        assert_eq!(resolved.model_key, "parakeet-unified-en");

        let avail = available_component_ids(&win_unified);
        assert!(avail.contains(&component_id::ASR_NVIDIA_CPU));
        assert!(avail.contains(&component_id::ASR_NVIDIA_CUDA));
        assert!(avail.contains(&component_id::ASR_TRANSCRIBE));
        assert!(avail.contains(&component_id::ONNXRUNTIME_CPU));
    }
}
