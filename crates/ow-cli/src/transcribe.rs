//! `transcribe <audio_path> [--format txt|json|srt|vtt] [--runtime-dir <dir>] [--model <path>]`
//!
//! Reads a WAV file directly via `ow-audio` or decodes MP3/M4A/FLAC/OGG/OPUS/MP4/MKV/WebM/AAC
//! audio via an optional `ffmpeg` CLI fallback (configurable via `OPENWHISPER_FFMPEG`), runs local
//! speech inference via `ow-engine`'s dynamically loaded `ParakeetBackend`, and prints the
//! transcript in the requested format.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use ow_audio::read_wav_as_16k_mono_f32;
use ow_core::{AppIdentity, AppPaths, AppSettings, catalog, speech_endpoints};
use ow_engine::backend::{ModelLoadConfig, ParakeetBackend, SpeechBackend, TranscribeOptions};
use ow_engine::cloud::{
    CloudEndpointConfig, CloudSpeechProtocol, DEFAULT_OPENAI_BASE_URL, OpenAiCompatibleBackend,
    ReqwestCloudTransport, response_format_for_endpoint,
};
use ow_engine::runtime::{find_transcribe_library, probe_runtime_dir};
use ow_engine::{DevicePreference, EngineKind, TARGET_SAMPLE_RATE, Transcript, TranscriptSegment};
use ow_platform::credentials::{CredentialStore, default_credential_store};
use serde_json::{Value, json};

/// Audio and video container extensions supported by `transcribe` (WAV natively via `ow-audio`,
/// compressed/container formats via `ffmpeg` CLI fallback).
pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "mp3", "m4a", "mp4", "flac", "ogg", "opus", "aac", "wma", "webm", "mkv", "mov",
    "aiff", "aif", "caf",
];

const TRANSCRIBE_USAGE: &str = "\
Usage: openwhisper-cli transcribe <audio_path> [options]

Supported inputs: WAV natively; MP3, M4A, FLAC, OGG, OPUS, AAC, MP4, MKV, WebM via ffmpeg.
Set OPENWHISPER_FFMPEG to the full executable path to use a specific FFmpeg installation.
RustyWhisper Client requires an explicit --cloud request. Local models require the full edition.

Options:
  --format txt|json|srt|vtt   Output format (default: txt).
  --runtime-dir <dir>         Speech runtime folder (auto-discovered from settings/AppPaths or OPENWHISPER_RUNTIME_DIR).
  --model <path|name>         Local model path (auto-discovered) or cloud model name (default: gpt-transcribe).
  --language <lang>           Language code (default: auto).
  --device auto|cpu|cuda|vulkan|metal
                              Execution device preference (default: auto).
  --gpu <index>               GPU device index (default: 0).
  --cloud                     Transcribe using the saved speech service (default: OpenAI).
  --cloud-endpoint <url>      Cloud speech endpoint base URL (implies --cloud; e.g. https://api.openai.com/v1).
  --api-key <key>             API key (or OPENWHISPER_CLOUD_API_KEY / provider variable / OS keyring).
  -h, --help                  Show this help message and exit.
";

/// Supported output formats for `transcribe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    #[default]
    Txt,
    Json,
    Srt,
    Vtt,
}

impl OutputFormat {
    /// Parse a case-insensitive format name (`txt`, `json`, `srt`, `vtt`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "txt" | "text" => Ok(Self::Txt),
            "json" => Ok(Self::Json),
            "srt" => Ok(Self::Srt),
            "vtt" | "webvtt" => Ok(Self::Vtt),
            other => Err(format!(
                "unsupported format '{other}' (expected txt, json, srt, or vtt)"
            )),
        }
    }
}

/// Parsed arguments for `transcribe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeArgs {
    pub wav_path: PathBuf,
    pub format: OutputFormat,
    pub runtime_dir: Option<PathBuf>,
    pub model_path: Option<PathBuf>,
    pub language: Option<String>,
    pub device: DevicePreference,
    pub gpu_index: i32,
    pub cloud: bool,
    pub cloud_endpoint: Option<String>,
    pub api_key: Option<String>,
}

/// Parse arguments after `transcribe`.
pub fn parse_transcribe_args(args: &[String]) -> Result<Option<TranscribeArgs>, String> {
    let mut wav_path: Option<PathBuf> = None;
    let mut format = OutputFormat::Txt;
    let mut runtime_dir: Option<PathBuf> = None;
    let mut model_path: Option<PathBuf> = None;
    let mut language: Option<String> = None;
    let mut device = DevicePreference::Auto;
    let mut gpu_index = 0_i32;
    let mut cloud = false;
    let mut cloud_endpoint: Option<String> = None;
    let mut api_key: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(None),
            "--format" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--format requires a value".to_owned())?;
                format = OutputFormat::parse(val)?;
                i += 2;
            }
            "--runtime-dir" | "--runtime" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| format!("{arg} requires a directory path"))?;
                runtime_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--model" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--model requires a path".to_owned())?;
                model_path = Some(PathBuf::from(val));
                i += 2;
            }
            "--language" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--language requires a value".to_owned())?;
                language = Some(val.clone());
                i += 2;
            }
            "--device" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--device requires a value".to_owned())?;
                device = parse_device(val)?;
                i += 2;
            }
            "--gpu" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--gpu requires a non-negative integer".to_owned())?;
                let parsed: i32 = val
                    .parse()
                    .map_err(|_| format!("invalid --gpu value '{val}'"))?;
                if parsed < 0 {
                    return Err("--gpu must be 0 or higher".to_owned());
                }
                gpu_index = parsed;
                i += 2;
            }
            "--cloud" => {
                cloud = true;
                i += 1;
            }
            "--cloud-endpoint" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--cloud-endpoint requires a URL".to_owned())?;
                if val.trim().is_empty() {
                    return Err("--cloud-endpoint must not be empty".to_owned());
                }
                cloud = true;
                cloud_endpoint = Some(val.trim().to_owned());
                i += 2;
            }
            "--api-key" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--api-key requires a value".to_owned())?;
                if val.trim().is_empty() {
                    return Err("--api-key must not be empty".to_owned());
                }
                api_key = Some(val.trim().to_owned());
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("unrecognized option: {other}"));
            }
            other => {
                if wav_path.is_none() {
                    wav_path = Some(PathBuf::from(other));
                } else {
                    return Err(format!("unexpected extra positional argument: {other}"));
                }
                i += 1;
            }
        }
    }

    let Some(wav_path) = wav_path else {
        return Err("missing required <audio_path>".to_owned());
    };

    if runtime_dir.is_none() {
        runtime_dir = std::env::var("OPENWHISPER_RUNTIME_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
    }
    if !cloud && model_path.is_none() {
        model_path = std::env::var("OPENWHISPER_MODEL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
    }
    if cloud_endpoint.is_none() {
        cloud_endpoint = std::env::var("OPENWHISPER_CLOUD_ENDPOINT")
            .ok()
            .filter(|v| !v.trim().is_empty());
    }
    if api_key.is_none() {
        api_key = std::env::var("OPENWHISPER_CLOUD_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty());
    }

    Ok(Some(TranscribeArgs {
        wav_path,
        format,
        runtime_dir,
        model_path,
        language,
        device,
        gpu_index,
        cloud,
        cloud_endpoint,
        api_key,
    }))
}

fn parse_device(raw: &str) -> Result<DevicePreference, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(DevicePreference::Auto),
        "cpu" => Ok(DevicePreference::Cpu),
        "cuda" => Ok(DevicePreference::Cuda),
        "vulkan" => Ok(DevicePreference::Vulkan),
        "metal" => Ok(DevicePreference::Metal),
        other => Err(format!(
            "unsupported --device '{other}' (expected auto, cpu, cuda, vulkan, or metal)"
        )),
    }
}

fn has_riff_wave_magic(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 12];
    f.read_exact(&mut header).is_ok() && &header[0..4] == b"RIFF" && &header[8..12] == b"WAVE"
}

fn decode_via_ffmpeg(
    path: &Path,
    ffmpeg_bin: Option<&Path>,
    format_label: &str,
) -> Result<Vec<f32>, String> {
    let missing = || {
        format!(
            "cannot decode {format_label} audio '{}'. {}",
            path.display(),
            ow_audio::media::MISSING_FFMPEG
        )
    };
    let ffmpeg_bin = ffmpeg_bin.ok_or_else(missing)?;
    let output = Command::new(ffmpeg_bin)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                missing()
            } else {
                format!(
                    "failed to launch '{}' to decode '{}': {e}",
                    ffmpeg_bin.display(),
                    path.display()
                )
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("unrecognized or corrupt audio stream");
        return Err(format!(
            "failed to decode audio '{}' via ffmpeg: {first_line}",
            path.display()
        ));
    }

    if output.stdout.len() < 4 || output.stdout.len() % 4 != 0 {
        return Err(format!(
            "no valid 16 kHz PCM audio samples decoded from '{}'",
            path.display()
        ));
    }

    let mut samples = Vec::with_capacity(output.stdout.len() / 4);
    for &chunk in output.stdout.as_chunks::<4>().0 {
        let sample = f32::from_le_bytes(chunk);
        samples.push(if sample.is_finite() { sample } else { 0.0 });
    }
    if samples.is_empty() {
        return Err(format!("no audio samples found in '{}'", path.display()));
    }
    Ok(samples)
}

/// Load `path` as 16 kHz mono `f32` PCM, using `ow-audio` natively for WAV files and falling back
/// to `ffmpeg_bin` for compressed audio/video formats (MP3, M4A, FLAC, OGG, OPUS, MP4, etc.).
pub fn load_audio_as_16k_mono_f32_with_ffmpeg(
    path: &Path,
    ffmpeg_bin: &Path,
) -> Result<Vec<f32>, String> {
    load_with_decoder(path, Some(ffmpeg_bin))
}

fn load_with_decoder(path: &Path, ffmpeg_bin: Option<&Path>) -> Result<Vec<f32>, String> {
    if !path.exists() {
        return Err(format!("audio file not found: {}", path.display()));
    }
    if !path.is_file() {
        return Err(format!("audio path is not a file: {}", path.display()));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let is_wav_ext = matches!(ext.as_deref(), Some("wav" | "wave"));
    let is_wav_magic = has_riff_wave_magic(path);

    if let Some(ref e) = ext
        && !SUPPORTED_AUDIO_EXTENSIONS.contains(&e.as_str())
        && !is_wav_magic
    {
        return Err(format!(
            "unsupported audio format '.{e}' for '{}' (supported: {})",
            path.display(),
            SUPPORTED_AUDIO_EXTENSIONS.join(", ")
        ));
    }

    if is_wav_ext || is_wav_magic {
        match read_wav_as_16k_mono_f32(path) {
            Ok(samples) if !samples.is_empty() => return Ok(samples),
            Ok(_) => {
                return Err(format!("no audio samples found in '{}'", path.display()));
            }
            Err(wav_err) => {
                // Retry compressed/exotic WAV variants through ffmpeg if available.
                if let Ok(samples) = decode_via_ffmpeg(path, ffmpeg_bin, "WAV") {
                    return Ok(samples);
                }
                return Err(format!("failed to read WAV {}: {wav_err}", path.display()));
            }
        }
    }

    let label = ext.as_deref().unwrap_or("audio");
    decode_via_ffmpeg(path, ffmpeg_bin, label)
}

/// Load `path` as 16 kHz mono `f32` PCM using native WAV decode or `OPENWHISPER_FFMPEG` / `ffmpeg`.
pub fn load_audio_as_16k_mono_f32(path: &Path) -> Result<Vec<f32>, String> {
    let tools = ow_platform::launch::media_tools();
    load_with_decoder(path, tools.ffmpeg.as_deref())
}

/// Run the `transcribe` CLI command.
pub fn run_transcribe_command(args: &[String]) -> i32 {
    let parsed = match parse_transcribe_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{TRANSCRIBE_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli transcribe: error: {msg}\n\n{TRANSCRIBE_USAGE}");
            return 2;
        }
    };

    if !parsed.cloud {
        use ow_platform::edition::Edition;
        let Ok(exe) = std::env::current_exe() else {
            eprintln!("openwhisper-cli transcribe: could not identify the installed edition.");
            return 2;
        };
        if exe.parent().map(Edition::installed) != Some(Edition::Full) {
            eprintln!(
                "openwhisper-cli transcribe: local models require the full edition. Use --cloud to explicitly request API transcription."
            );
            return 2;
        }
    }
    let paths = AppPaths::resolve_current();
    let settings = load_settings_or_default(&paths.settings_file());

    if parsed.cloud {
        let store = default_credential_store();
        let cloud_cfg = match resolve_cloud_config(&parsed, &settings, store.as_ref()) {
            Ok(cfg) => cfg,
            Err(msg) => {
                eprintln!("openwhisper-cli transcribe: error: {msg}");
                return 2;
            }
        };
        return match transcribe_via_cloud(&parsed, cloud_cfg) {
            Ok((formatted, summary)) => {
                println!("{formatted}");
                eprintln!("{summary}");
                0
            }
            Err(err) => {
                eprintln!("openwhisper-cli transcribe: {err}");
                1
            }
        };
    }

    let (auto_runtime, auto_model) = discover_local_runtime_and_model(&paths, &settings);
    let Some(runtime_dir) = parsed.runtime_dir.clone().or(auto_runtime) else {
        eprintln!(
            "openwhisper-cli transcribe: error: no speech runtime given or discovered. Pass --runtime-dir, set OPENWHISPER_RUNTIME_DIR, or pass --cloud."
        );
        return 2;
    };
    let Some(model_path) = parsed.model_path.clone().or(auto_model) else {
        eprintln!(
            "openwhisper-cli transcribe: error: no speech model given or discovered. Pass --model, set OPENWHISPER_MODEL, or pass --cloud."
        );
        return 2;
    };

    let backend = ParakeetBackend::isolated_current_exe();
    match transcribe_with_backend(&backend, &parsed, runtime_dir, model_path) {
        Ok((formatted, summary)) => {
            println!("{formatted}");
            eprintln!("{summary}");
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli transcribe: {err}");
            1
        }
    }
}

/// Auto-discover local speech runtime directory and model path from `AppPaths` and
/// `openwhisper_settings.json` when not explicitly passed on the CLI.
#[must_use]
pub fn discover_local_runtime_and_model(
    paths: &AppPaths,
    settings: &AppSettings,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let backend = settings.speech.selected_model.trim();
    if catalog::is_local_backend(backend) && backend != "parakeet" {
        // The app's own download of the model chosen there, on the runtime that reads it.
        let model = catalog::selected_model_for_backend(settings, backend)
            .ok()
            .and_then(|key| catalog::find_speech_model(&key))
            .and_then(|m| {
                let file = m.artifacts.iter().find(|a| a.name.ends_with(".gguf"))?;
                Some(paths.models_dir.join(m.key).join(file.name))
            })
            .filter(|path| path.is_file());
        let runtime = if catalog::uses_transcribe_cpp(backend) {
            Some(
                paths
                    .runtimes_dir
                    .join(catalog::component_id::ASR_TRANSCRIBE),
            )
            .filter(|dir| find_transcribe_library(dir).is_ok())
        } else {
            discover_runtime_dir(paths, settings)
        };
        if runtime.is_some() && model.is_some() {
            return (runtime, model);
        }
    }
    let runtime = discover_runtime_dir(paths, settings);
    let model = discover_model_path(paths, settings);
    (runtime, model)
}

/// The engine a runtime folder and model file belong to.
fn engine_for(runtime_dir: &Path, model_path: &Path) -> EngineKind {
    let name = model_path.to_string_lossy().to_ascii_lowercase();
    if find_transcribe_library(runtime_dir).is_ok() {
        EngineKind::TranscribeCpp
    } else if name.contains("nemotron") {
        EngineKind::Nemotron
    } else {
        EngineKind::ParakeetTdt
    }
}

fn discover_runtime_dir(paths: &AppPaths, settings: &AppSettings) -> Option<PathBuf> {
    // 1. Explicit `runtime_dir` / `fv_runtime_dir` in settings.
    let configured = settings.speech.runtime_dir.trim();
    if !configured.is_empty() {
        let candidate = PathBuf::from(configured);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }

    // 2. Installed component runtimes under `<data_dir>/components` or `<local_app_dir>/components`.
    let preferred_name = settings.speech.speech_runtime.trim();
    for root in [
        paths.data_dir.join("components"),
        paths.runtimes_dir.clone(),
    ] {
        if !root.is_dir() {
            continue;
        }
        if !preferred_name.is_empty() {
            for sub in [
                root.join(preferred_name),
                root.join(format!("nemo-{preferred_name}")),
                root.join("nemo").join(preferred_name),
            ] {
                if sub.is_dir() && probe_runtime_dir(&sub).is_ok() {
                    return Some(sub);
                }
            }
        }
        if probe_runtime_dir(&root).is_ok() {
            return Some(root);
        }
        if let Ok(entries) = fs::read_dir(&root) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                if probe_runtime_dir(&dir).is_ok() {
                    return Some(dir);
                }
            }
        }
    }
    None
}

fn discover_model_path(paths: &AppPaths, settings: &AppSettings) -> Option<PathBuf> {
    // 1. Explicit `local_asr_models[<selected_model>]` or `"parakeet"` entry in settings.
    let selected = settings.speech.selected_model.trim();
    let mut keys = Vec::new();
    if !selected.is_empty() {
        keys.push(selected);
    }
    if selected != "parakeet" {
        keys.push("parakeet");
    }
    for key in keys {
        if let Some(val) = settings.speech.local_asr_models.get(key) {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            let direct = PathBuf::from(trimmed);
            if direct.exists() {
                return Some(direct);
            }
            for base in [
                paths.data_dir.join("speech-models"),
                paths.models_dir.clone(),
            ] {
                let joined = base.join(trimmed);
                if joined.exists() {
                    return Some(joined);
                }
            }
        }
    }

    // 2. Explicit extra setting (`model_path` / `local_model_path`) if saved by older/custom configs.
    for key in ["model_path", "local_model_path"] {
        if let Some(val) = settings.extra.get(key).and_then(Value::as_str) {
            let p = PathBuf::from(val.trim());
            if !val.trim().is_empty() && p.exists() {
                return Some(p);
            }
        }
    }

    // 3. Scan `<data_dir>/speech-models` then `<local_app_dir>/speech-models` for recognizable models.
    for root in [
        paths.data_dir.join("speech-models"),
        paths.models_dir.clone(),
    ] {
        if !root.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&root) {
            let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            items.sort();
            for item in items {
                if is_recognized_model_path(&item) {
                    return Some(item);
                }
            }
        }
    }
    None
}

fn is_recognized_model_path(path: &Path) -> bool {
    if path.is_file() {
        return matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("gguf" | "onnx" | "nemo" | "bin")
        );
    }
    if path.is_dir() {
        if path.join("tokens.txt").is_file() || path.join("model.onnx").is_file() {
            return true;
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file()
                    && matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(str::to_ascii_lowercase)
                            .as_deref(),
                        Some("gguf" | "onnx" | "nemo")
                    )
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Resolve cloud transcription configuration from CLI flags, `openwhisper_settings.json`,
/// and the OS credential store.
pub fn resolve_cloud_config(
    args: &TranscribeArgs,
    settings: &AppSettings,
    credential_store: &dyn CredentialStore,
) -> Result<CloudEndpointConfig, String> {
    resolve_cloud_config_with(args, settings, credential_store, |name| {
        std::env::var(name).ok()
    })
}

fn resolve_cloud_config_with(
    args: &TranscribeArgs,
    settings: &AppSettings,
    store: &dyn CredentialStore,
    environment: impl Fn(&str) -> Option<String>,
) -> Result<CloudEndpointConfig, String> {
    let speech = &settings.speech;
    let selected = speech.api_transcription_endpoint.trim();
    let (mut endpoint, mut saved_model) =
        speech_endpoints::current(speech, &chrono::Utc::now().date_naive().to_string());
    let requested = args.cloud_endpoint.as_deref().or_else(|| {
        if selected.starts_with("https://") || selected.starts_with("http://") {
            return Some(selected);
        }
        // Legacy/custom URLs predate the preset list. Never silently fall back
        // to sending their recordings to a hosted provider.
        if !selected.is_empty() && selected != endpoint.id {
            let entry = speech.api_transcription_servers.as_ref()?.get(selected)?;
            return ["base_url", "url", "endpoint"]
                .iter()
                .find_map(|field| entry.get(field)?.as_str());
        }
        None
    });
    if let Some(url) = requested {
        let url = speech_endpoints::valid_server_url(url)?;
        if endpoint
            .base_url
            .as_deref()
            .unwrap_or(DEFAULT_OPENAI_BASE_URL)
            != url
        {
            // A URL override may not carry a different service's saved key with it.
            let known = speech_endpoints::SPEECH_ENDPOINT_IDS
                .iter()
                .map(|id| speech_endpoints::configured_endpoint(id, &Value::Null))
                .find(|ep| {
                    !ep.configurable
                        && ep.base_url.as_deref().unwrap_or(DEFAULT_OPENAI_BASE_URL) == url
                });
            endpoint = known
                .unwrap_or_else(|| speech_endpoints::configured_endpoint("custom", &Value::Null));
            endpoint.base_url = Some(url);
            saved_model = endpoint.default_model.clone();
        }
    } else if !selected.is_empty() && endpoint.id != selected {
        return Err("The saved speech service is unavailable. Choose one in Settings.".into());
    }
    let service = AppIdentity::openwhisper().credential_service;
    let from_store = |name: &str| {
        store
            .get(service, name)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    };
    let key_name = endpoint.api_key_env.as_str();
    let api_key = args
        .api_key
        .clone()
        .filter(|k| !k.trim().is_empty())
        .or_else(|| {
            if key_name.is_empty() {
                return None;
            }
            if endpoint.configurable {
                return from_store(&speech_endpoints::credential_account(&endpoint)?).or_else(
                    || {
                        environment(speech_endpoints::server_environment_name(key_name)?)
                            .filter(|key| !key.trim().is_empty())
                    },
                );
            }
            let owner = if endpoint.id == "gemini" {
                "google"
            } else {
                &endpoint.id
            };
            let key = from_store(&format!("api_key_{owner}")).or_else(|| from_store(key_name));
            if key.is_some() {
                return key;
            }
            if endpoint.is_openai()
                && let Some(key) = from_store("OPENWHISPER_CLOUD_API_KEY")
            {
                return Some(key);
            }
            environment(key_name).filter(|key| !key.trim().is_empty())
        });
    if api_key.is_none() && !key_name.is_empty() {
        if endpoint.configurable && speech_endpoints::server_environment_name(key_name).is_none() {
            return Err(format!(
                "The variable {key_name} is reserved. Pass --api-key or save a key for this speech server in Settings."
            ));
        }
        return Err(format!(
            "no cloud API key found. Pass --api-key, set {key_name}, or save a key for {} in Settings.",
            endpoint.name
        ));
    }
    let model = args
        .model_path
        .as_ref()
        .and_then(|p| p.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(saved_model);
    Ok(CloudEndpointConfig {
        response_format: response_format_for_endpoint(endpoint.is_openai(), &model),
        timeout_s: endpoint.timeout_s() as f64,
        name: endpoint.id,
        base_url: endpoint
            .base_url
            .unwrap_or_else(|| DEFAULT_OPENAI_BASE_URL.to_owned()),
        api_key,
        model,
        auto_language: endpoint.auto_language,
        clean_transcript: settings.speech.transcript_style != "verbatim",
    })
}

/// Transcribe `args.wav_path` using [`ReqwestCloudTransport`] + [`OpenAiCompatibleBackend`].
pub fn transcribe_via_cloud(
    args: &TranscribeArgs,
    cloud_cfg: CloudEndpointConfig,
) -> Result<(String, String), String> {
    let pcm_16k = load_audio_as_16k_mono_f32(&args.wav_path)?;
    let audio_s = pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);

    let endpoint_label = cloud_cfg.base_url.clone();
    let model_label = cloud_cfg.model.clone();
    let transport = ReqwestCloudTransport::new()
        .map_err(|e| format!("failed to initialize cloud HTTP transport: {e}"))?;
    let protocol = CloudSpeechProtocol::for_destination(&cloud_cfg.name, &cloud_cfg.model);
    let optional_key = cloud_cfg.api_key.is_none();
    let backend = OpenAiCompatibleBackend::new(transport, cloud_cfg)
        .with_protocol(protocol)
        .with_optional_key(optional_key);

    let decode_start = Instant::now();
    let transcript = backend
        .transcribe(
            &pcm_16k,
            &TranscribeOptions {
                language: args.language.clone(),
                ..TranscribeOptions::default()
            },
            None,
        )
        .map_err(|e| format!("cloud transcription failed: {e}"))?;
    let decode_s = decode_start.elapsed().as_secs_f64();

    let formatted = format_transcript(&transcript, args.format, &args.wav_path);
    let rtf = if decode_s > 0.0 {
        audio_s / decode_s
    } else {
        0.0
    };
    let summary = format!(
        "cloud {endpoint_label} ({model_label}) | audio {audio_s:.2} s | decode {decode_s:.2} s ({rtf:.1}x real time)"
    );
    Ok((formatted, summary))
}

fn load_settings_or_default(path: &Path) -> AppSettings {
    if !path.is_file() {
        return AppSettings::default();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| AppSettings::from_json_str(&raw).ok())
        .unwrap_or_default()
}

/// Execute audio decoding, model load, transcription, and formatting using any [`SpeechBackend`].
pub fn transcribe_with_backend(
    backend: &dyn SpeechBackend,
    args: &TranscribeArgs,
    runtime_dir: PathBuf,
    model_path: PathBuf,
) -> Result<(String, String), String> {
    let pcm_16k = load_audio_as_16k_mono_f32(&args.wav_path)?;
    let audio_s = pcm_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE);

    let load_start = Instant::now();
    let model_label = model_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("parakeet")
        .to_owned();
    let info = backend
        .load_model(ModelLoadConfig {
            engine: engine_for(&runtime_dir, &model_path),
            runtime_dir,
            model_path,
            model_key: model_label.clone(),
            model_label,
            requested_device: args.device,
            gpu_index: args.gpu_index,
            default_language: args.language.clone().unwrap_or_else(|| "auto".to_owned()),
            ..ModelLoadConfig::default()
        })
        .map_err(|e| format!("failed to load speech model: {e}"))?;
    let load_s = load_start.elapsed().as_secs_f64();

    let decode_start = Instant::now();
    let transcript = backend
        .transcribe(
            &pcm_16k,
            &TranscribeOptions {
                language: args.language.clone(),
                ..TranscribeOptions::default()
            },
            None,
        )
        .map_err(|e| format!("transcription failed: {e}"))?;
    let decode_s = decode_start.elapsed().as_secs_f64();

    let formatted = format_transcript(&transcript, args.format, &args.wav_path);
    let device_label = info.active_device.map_or("unknown", |d| d.label());
    let runtime_ver = info.runtime_version.as_deref().unwrap_or("unknown");
    let rtf = if decode_s > 0.0 {
        audio_s / decode_s
    } else {
        0.0
    };
    let summary = format!(
        "runtime {runtime_ver} on {device_label} | audio {audio_s:.2} s | load {load_s:.2} s | decode {decode_s:.2} s ({rtf:.1}x real time)"
    );

    Ok((formatted, summary))
}

/// Format a [`Transcript`] as `txt`, `json`, `srt`, or `vtt`.
#[must_use]
pub fn format_transcript(transcript: &Transcript, format: OutputFormat, source: &Path) -> String {
    match format {
        OutputFormat::Txt => transcript.text.clone(),
        OutputFormat::Json => serde_json::to_string_pretty(&json!({
            "source": source.to_string_lossy(),
            "text": transcript.text,
            "audio_processed_s": transcript.audio_processed_s,
            "segments": transcript.segments,
            "words": transcript.words,
        }))
        .unwrap_or_else(|_| "{}".to_owned()),
        OutputFormat::Srt => format_srt(transcript),
        OutputFormat::Vtt => format_vtt(transcript),
    }
}

fn effective_segments(transcript: &Transcript) -> Vec<TranscriptSegment> {
    if !transcript.segments.is_empty() {
        return transcript.segments.clone();
    }
    if transcript.text.trim().is_empty() {
        return Vec::new();
    }
    vec![TranscriptSegment {
        text: transcript.text.trim().to_owned(),
        start_s: 0.0,
        end_s: transcript.audio_processed_s.max(0.1),
    }]
}

fn format_srt(transcript: &Transcript) -> String {
    let segs = effective_segments(transcript);
    let mut out = String::new();
    for (idx, seg) in segs.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            idx + 1,
            format_timestamp(seg.start_s, ','),
            format_timestamp(seg.end_s.max(seg.start_s), ','),
            seg.text.trim()
        ));
    }
    out.trim_end_matches('\n').to_owned()
}

fn format_vtt(transcript: &Transcript) -> String {
    let segs = effective_segments(transcript);
    let mut out = String::from("WEBVTT\n");
    for seg in &segs {
        out.push('\n');
        out.push_str(&format!(
            "{} --> {}\n{}\n",
            format_timestamp(seg.start_s, '.'),
            format_timestamp(seg.end_s.max(seg.start_s), '.'),
            seg.text.trim()
        ));
    }
    out.trim_end_matches('\n').to_owned()
}

fn format_timestamp(seconds: f64, decimal_sep: char) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let total_m = total_s / 60;
    let m = total_m % 60;
    let h = total_m / 60;
    format!("{h:02}:{m:02}:{s:02}{decimal_sep}{ms:03}")
}

#[cfg(test)]
mod cloud_settings {
    use super::*;
    use ow_platform::credentials::MemoryCredentialStore;

    fn args() -> TranscribeArgs {
        TranscribeArgs {
            wav_path: "fake.wav".into(),
            format: OutputFormat::Txt,
            runtime_dir: None,
            model_path: None,
            language: None,
            device: DevicePreference::Auto,
            gpu_index: 0,
            cloud: true,
            cloud_endpoint: None,
            api_key: None,
        }
    }

    #[test]
    fn named_provider_gets_only_its_key_and_selected_style() {
        let mut s = AppSettings::default();
        s.speech.transcript_style = "verbatim".into();
        speech_endpoints::apply_choice(
            &mut s.speech,
            "cohere",
            Some("cohere-transcribe-2.0-nano"),
            None,
            "2026-12-29",
        )
        .unwrap();
        let store = MemoryCredentialStore::new();
        let service = AppIdentity::openwhisper().credential_service;
        store.set(service, "api_key_openai", "fake-openai").unwrap();
        let fail = resolve_cloud_config_with(&args(), &s, &store, |name| {
            assert_eq!(name, "COHERE_API_KEY");
            None
        })
        .unwrap_err();
        assert!(fail.contains("COHERE_API_KEY"));
        store.set(service, "api_key_cohere", "fake-cohere").unwrap();
        let cloud = resolve_cloud_config_with(&args(), &s, &store, |_| None).unwrap();
        assert_eq!(cloud.api_key.as_deref(), Some("fake-cohere"));
        assert_eq!(cloud.base_url, "https://api.cohere.com/v2");
        assert_eq!(cloud.model, "cohere-transcribe-2.0-nano");
        assert!(!cloud.clean_transcript);
    }

    #[test]
    fn server_uses_only_its_saved_key_or_a_dedicated_variable() {
        let mut settings = AppSettings::default();
        let store = MemoryCredentialStore::new();
        let service = AppIdentity::openwhisper().credential_service;
        let configure = |settings: &mut AppSettings, path: &str, name: &str| {
            speech_endpoints::apply_choice(
                &mut settings.speech,
                "custom",
                None,
                Some(&speech_endpoints::SpeechServerEdit {
                    id: "custom".into(),
                    model: "my-asr".into(),
                    base_url: format!("https://speech.example/{path}"),
                    api_key_env: name.into(),
                }),
                "2026-12-29",
            )
            .unwrap();
        };
        configure(&mut settings, "a", "LOCAL_ASR_KEY");
        let env = resolve_cloud_config_with(&args(), &settings, &store, |name| {
            assert_eq!(name, "LOCAL_ASR_KEY");
            Some("fake-env".into())
        })
        .unwrap();
        assert_eq!(env.api_key.as_deref(), Some("fake-env"));
        let (account, _) = speech_endpoints::keyed_servers(&settings.speech)
            .pop()
            .unwrap();
        store.set(service, &account, "fake-saved").unwrap();
        let saved = resolve_cloud_config_with(&args(), &settings, &store, |_| {
            panic!("saved server key takes precedence")
        })
        .unwrap();
        assert_eq!(saved.api_key.as_deref(), Some("fake-saved"));
        configure(&mut settings, "b", "LOCAL_ASR_KEY");
        assert!(resolve_cloud_config_with(&args(), &settings, &store, |_| None).is_err());
        configure(&mut settings, "a", "OPENAI_API_KEY");
        store.set(service, "api_key_openai", "fake-hosted").unwrap();
        let error = resolve_cloud_config_with(&args(), &settings, &store, |_| {
            panic!("must not read a hosted service key")
        })
        .unwrap_err();
        assert!(error.contains("reserved"));
    }

    #[test]
    fn external_override_never_inherits_provider_credentials() {
        let mut settings = AppSettings::default();
        let mut request = args();
        let store = MemoryCredentialStore::new();
        store
            .set(
                AppIdentity::openwhisper().credential_service,
                "api_key_openai",
                "fake-openai",
            )
            .unwrap();
        request.cloud_endpoint = Some("https://api.openai.com.example/v1".into());
        let cloud = resolve_cloud_config_with(&request, &settings, &store, |_| {
            panic!("unexpected key lookup")
        })
        .unwrap();
        assert!(cloud.api_key.is_none());
        assert_eq!(cloud.name, "custom");
        request.api_key = Some("fake-explicit".into());
        let cloud = resolve_cloud_config_with(&request, &settings, &store, |_| None).unwrap();
        assert_eq!(cloud.api_key.as_deref(), Some("fake-explicit"));
        request.cloud_endpoint = Some("https://user@service.example/v1".into());
        assert!(resolve_cloud_config_with(&request, &settings, &store, |_| None).is_err());
        settings.speech.api_transcription_endpoint = "missing-provider".into();
        assert!(resolve_cloud_config_with(&args(), &settings, &store, |_| None).is_err());
    }
}
