//! Speech runtime/model auto-discovery, component catalog & verified downloads,
//! hard-link model/runtime adoption, and GPU crash-offer detection
//! (`a03-cpu-runtime-offer-after-crash`, `a14-staged-component-change`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ow_core::{AppIdentity, AppPaths, AppSettings, HfAccessPolicy, StagedChange, catalog};
use ow_engine::backend::{ModelLoadConfig, SpeechBackend};
use ow_engine::runtime::validate_runtime_dir;
use ow_engine::{DevicePreference, EngineKind};
use ow_platform::components::{
    ChangeOutcome, ComponentAdopter, ComponentManifest, ComponentStore, DownloadOptions,
    DownloadPhase, MODEL_INSTALLED_FILE, ReqwestHttpTransfer, VerifiedDownloader,
};
use ow_platform::process::CancelToken as PlatformCancelToken;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{info, warn};

use crate::controller::EventEmitter;

/// Mirrors `ComponentInfo` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiComponentInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub version: String,
    pub size_bytes: u64,
    pub restart_required: bool,
    pub detail: String,
    #[serde(default)]
    pub downloading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_dir: Option<String>,
    #[serde(default)]
    pub hf_offline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
}

impl UiComponentInfo {
    /// Installed and usable now, including user-managed runtimes and a working
    /// previous release. Staged changes count separately until restart.
    #[must_use]
    pub fn usable(&self) -> bool {
        matches!(
            self.status.as_str(),
            "installed" | "external" | "update_available"
        )
    }
}

/// Mirrors `DownloadComponentResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DownloadComponentResult {
    pub started: bool,
    pub status: String,
    pub message: String,
}

/// Mirrors `RemoveComponentResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoveComponentResult {
    pub removed: bool,
    pub restart_required: bool,
    pub message: String,
}

/// Mirrors `AdoptModelsResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AdoptModelsResult {
    pub adopted_runtimes: usize,
    pub adopted_models: usize,
    pub warnings: Vec<String>,
}

/// Mirrors `DismissGpuCrashOfferResult` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DismissGpuCrashOfferResult {
    pub switched: bool,
    pub runtime: String,
}

/// Detected previous-session speech runtime crash eligible for a one-time CPU fallback offer
/// (`a03-cpu-runtime-offer-after-crash`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuCrashOffer {
    pub crash_log_path: PathBuf,
    pub crash_module: String,
    pub crash_time: String,
    pub message: String,
}

/// Map UI-friendly component IDs (e.g. `nemo-speech-cpu`, `parakeet-tdt-0.6b-v3`) to canonical
/// `ow_core::catalog` component or model IDs while preserving canonical IDs unchanged.
#[must_use]
pub fn normalize_component_id(raw: &str) -> &str {
    match raw.trim() {
        "nemo-speech-cpu" => catalog::component_id::ASR_NVIDIA_CPU,
        "nemo-speech-cuda" => catalog::component_id::ASR_NVIDIA_CUDA,
        "nemo-speech-vulkan" => catalog::component_id::ASR_NVIDIA_VULKAN,
        "nemo-speech-metal" => catalog::component_id::ASR_NVIDIA_METAL,
        "parakeet-tdt-0.6b-v3" | "parakeet-tdt-0.6b-v2" => "parakeet-v3",
        "orukeet-tdt-0.6b" => "orukeet-v0.1",
        other => other,
    }
}

fn has_runtime_libraries(dir: &Path, id: &str) -> bool {
    use catalog::component_id::*;
    let device = match id {
        ONNXRUNTIME_CPU => return ow_engine::runtime::find_onnxruntime_library(dir).is_ok(),
        ASR_TRANSCRIBE => return ow_engine::runtime::find_transcribe_library(dir).is_ok(),
        ASR_NVIDIA_CPU => DevicePreference::Cpu,
        ASR_NVIDIA_CUDA => DevicePreference::Cuda,
        ASR_NVIDIA_VULKAN => DevicePreference::Vulkan,
        ASR_NVIDIA_METAL => DevicePreference::Metal,
        _ => return false,
    };
    validate_runtime_dir(dir, "parakeet", device, 0).is_ok()
}

fn external_runtime(settings: &AppSettings) -> Option<&'static str> {
    use catalog::component_id::*;
    use ow_engine::runtime::{GpuBackendKind, probe_runtime_dir};
    let custom = settings.extra.get("runtime_dir")?.as_str()?.trim();
    if custom.is_empty() {
        return None;
    }
    let probe = probe_runtime_dir(Path::new(custom)).ok()?;
    Some(match probe.preferred_gpu_backend() {
        None => ASR_NVIDIA_CPU,
        Some(GpuBackendKind::Cuda) => ASR_NVIDIA_CUDA,
        Some(GpuBackendKind::Metal) => ASR_NVIDIA_METAL,
        Some(GpuBackendKind::Vulkan) => ASR_NVIDIA_VULKAN,
    })
}

/// Inspect all known native runtimes (`ComponentStore`) and speech models (`models_dir`)
/// for the Settings -> Speech Engine / Components panel.
#[must_use]
pub fn list_all_components(
    paths: &AppPaths,
    store: &ComponentStore,
    settings: &AppSettings,
) -> Vec<UiComponentInfo> {
    use ow_core::ComponentState;
    let external = external_runtime(settings);
    let mut out = Vec::new();
    let current_platform = catalog::PlatformTag::current();

    // 1. Native runtime components from the pinned catalog for the current platform (or Windows fallback).
    let mut seen_runtime_ids = std::collections::BTreeSet::new();
    for entry in catalog::COMPONENT_CATALOG {
        if let Some(plat) = current_platform
            && entry.platform != plat
        {
            continue;
        }
        if !seen_runtime_ids.insert(entry.component_id) {
            continue;
        }
        let info = store.inspect_runtime(entry, external == Some(entry.component_id), |dir| {
            has_runtime_libraries(dir, entry.component_id)
        });
        let restart_required = info.staged != StagedChange::None;
        let status = match info.staged {
            StagedChange::Install => "staged",
            StagedChange::Removal => "pending_removal",
            StagedChange::None => match info.state {
                ComponentState::Installed => "installed",
                ComponentState::External => "external",
                ComponentState::Broken => "broken",
                ComponentState::Incompatible => "incompatible",
                ComponentState::UpdateAvailable => "update_available",
                ComponentState::NotInstalled
                    if info.available_version.is_some() && info.reason.is_empty() =>
                {
                    "available"
                }
                ComponentState::NotInstalled => "unavailable",
            },
        }
        .to_owned();
        let detail = if info.reason.is_empty() {
            info.summary
        } else {
            format!("{} {}", info.summary, info.reason)
        };

        out.push(UiComponentInfo {
            id: entry.component_id.to_owned(),
            downloading: store.runtime_downloading(entry.component_id),
            models_dir: None,
            hf_offline: false,
            runtime_id: None,
            gpu_runtime: None,
            gpu_name: None,
            name: entry.display_name.to_owned(),
            kind: "runtime".to_owned(),
            status,
            version: info
                .installed_version
                .unwrap_or_else(|| entry.version.to_owned()),
            size_bytes: match info.state {
                ComponentState::Installed => info.install_bytes,
                ComponentState::External => 0,
                _ => info.download_bytes,
            },
            restart_required,
            detail,
        });
    }

    // 2. Local speech models.
    let hf_offline =
        ow_core::hf_access::is_hf_hub_offline(std::env::var("HF_HUB_OFFLINE").ok().as_deref());
    let host = catalog::HostCapabilities {
        platform: current_platform,
        installed_components: out
            .iter()
            .filter(|c| c.usable())
            .map(|c| c.id.clone())
            .collect(),
        nvidia_gpu: ow_platform::gpu::nvidia_gpu().map(ow_core::NvidiaGpu::to_info),
        ..Default::default()
    };
    // Only Linux has a published Vulkan build of NeMo. Check for a system
    // loader without loading third-party libraries into the desktop process.
    let vulkan = cfg!(target_os = "linux")
        && ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"]
            .iter()
            .any(|dir| Path::new(dir).join("libvulkan.so.1").is_file());
    for model in catalog::SPEECH_MODELS {
        let model_dir = paths.models_dir.join(model.key);
        let installed = is_model_dir_installed(&model_dir, model);
        let size_bytes: u64 = model.artifacts.iter().map(|a| a.size_bytes).sum();
        let runtime = catalog::runtime_for_download(model.backend, settings, &host);
        let gpu = catalog::gpu_runtime_offer(model.key, settings, &host, vulkan);
        out.push(UiComponentInfo {
            id: model.key.to_owned(),
            downloading: false,
            models_dir: Some(paths.models_dir.display().to_string()),
            hf_offline,
            runtime_id: Some(runtime.to_owned()),
            gpu_runtime: gpu.map(str::to_owned),
            gpu_name: gpu.and_then(|_| host.nvidia_gpu.as_ref().map(|gpu| gpu.short_name())),
            name: model.label.to_owned(),
            kind: "model".to_owned(),
            status: if installed {
                "installed".to_owned()
            } else {
                "available".to_owned()
            },
            version: model.revision.chars().take(8).collect(),
            size_bytes,
            restart_required: false,
            detail: model.purpose.to_owned(),
        });
    }

    out
}

/// Require the selected GGUF artifact with its pinned byte length.
#[must_use]
pub fn is_model_dir_installed(model_dir: &Path, desc: &catalog::SpeechModelDescriptor) -> bool {
    ow_engine::model_files::installed_bytes(model_dir, desc).is_some()
}

/// Discover the first valid `NeMo-Speech.cpp` runtime directory across custom `runtime_dir`
/// and `paths.runtimes_dir` respecting `device_pref`.
#[must_use]
pub fn discover_runtime_dir(
    paths: &AppPaths,
    settings: &AppSettings,
    device_pref: DevicePreference,
) -> Option<(PathBuf, String)> {
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();

    // 1. Explicit custom runtime_dir override from settings (`extra["runtime_dir"]` or `speech.runtime_dir`).
    if let Some(custom) = settings
        .extra
        .get("runtime_dir")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        candidates.push((PathBuf::from(custom), "custom".to_owned()));
    }

    // 2. Installed components ordered by device preference.
    let ordered_ids: &[&str] = match device_pref {
        DevicePreference::Cpu => &[catalog::component_id::ASR_NVIDIA_CPU],
        DevicePreference::Cuda => &[
            catalog::component_id::ASR_NVIDIA_CUDA,
            catalog::component_id::ASR_NVIDIA_CPU,
        ],
        DevicePreference::Vulkan => &[
            catalog::component_id::ASR_NVIDIA_VULKAN,
            catalog::component_id::ASR_NVIDIA_CPU,
        ],
        DevicePreference::Metal => &[
            catalog::component_id::ASR_NVIDIA_METAL,
            catalog::component_id::ASR_NVIDIA_CPU,
        ],
        DevicePreference::Auto => &[
            catalog::component_id::ASR_NVIDIA_CUDA,
            catalog::component_id::ASR_NVIDIA_VULKAN,
            catalog::component_id::ASR_NVIDIA_METAL,
            catalog::component_id::ASR_NVIDIA_CPU,
        ],
    };

    for id in ordered_ids {
        let dir = paths.runtimes_dir.join(id);
        if dir.is_dir() {
            candidates.push((dir, (*id).to_owned()));
        }
    }

    for (dir, id) in candidates {
        if validate_runtime_dir(&dir, "parakeet", device_pref, 0).is_ok() {
            return Some((dir, id));
        }
    }
    None
}

/// Only activate the selected model. Never label another local file with its name.
#[must_use]
pub fn discover_model_file(
    paths: &AppPaths,
    preferred_key: &str,
) -> Option<(String, String, PathBuf)> {
    let desc = catalog::find_speech_model(normalize_component_id(preferred_key))?;
    let dir = paths.models_dir.join(desc.key);
    if !is_model_dir_installed(&dir, desc) {
        return None;
    }
    let artifact = desc.artifacts.iter().find(|a| a.name.ends_with(".gguf"))?;
    Some((
        desc.key.to_owned(),
        desc.label.to_owned(),
        dir.join(artifact.name),
    ))
}

/// Auto-discover an installed runtime & model and attempt to load them into `speech_backend`.
/// Intended to run on a background worker thread right after desktop startup.
pub fn auto_discover_and_load_runtime(
    paths: &AppPaths,
    store: &ComponentStore,
    settings: &AppSettings,
    speech_backend: &Arc<dyn SpeechBackend>,
) -> Result<(), String> {
    let device_str =
        catalog::selected_device_for_backend(settings, &settings.speech.selected_model);
    let device_pref = parse_device_preference(&device_str);
    let model_key = catalog::selected_model_for_backend(settings, &settings.speech.selected_model)
        .unwrap_or_else(|_| "parakeet-v3".to_owned());

    let current = speech_backend.runtime_info();
    if current.state == ow_engine::backend::ReadyState::Ready && current.backend_id == "parakeet" {
        if current.model_key.as_deref() == Some(&model_key)
            && current.requested_device == device_pref
        {
            return Ok(());
        }
        if let Err(err) = speech_backend.unload() {
            return Err(format!("Unable to unload previous model: {err}"));
        }
    }
    let backend = settings.speech.selected_model.as_str();
    let found_runtime = if catalog::uses_transcribe_cpp(backend) {
        let id = catalog::component_id::ASR_TRANSCRIBE;
        let dir = paths.runtimes_dir.join(id);
        ow_engine::runtime::find_transcribe_library(&dir)
            .ok()
            .map(|_| (dir, id.to_owned()))
    } else {
        discover_runtime_dir(paths, settings, device_pref)
    };
    let Some((runtime_dir, runtime_id)) = found_runtime else {
        info!(
            "No compatible installed speech runtime discovered yet; waiting for download/adoption"
        );
        return Ok(());
    };
    let source = match ow_core::custom_speech::find(settings, &model_key) {
        Some(model) => {
            let model = ow_engine::custom_speech::prepare(model)?;
            Some((model.key, model.label, PathBuf::from(model.path)))
        }
        None => discover_model_file(paths, &model_key),
    };
    let Some((found_key, found_label, model_path)) = source else {
        info!(
            runtime = %runtime_id,
            "Speech runtime discovered, but no .gguf speech model found in {}",
            paths.models_dir.display()
        );
        return Ok(());
    };

    let config = ModelLoadConfig {
        engine: match backend {
            "nemotron" => EngineKind::Nemotron,
            _ if catalog::uses_transcribe_cpp(backend) => EngineKind::TranscribeCpp,
            _ => EngineKind::ParakeetTdt,
        },
        runtime_dir,
        model_path,
        model_key: found_key.clone(),
        model_label: found_label,
        requested_device: device_pref,
        gpu_index: 0,
        default_language: settings.speech.local_asr_language.clone(),
        clean_transcript: settings.speech.transcript_style != "verbatim",
    };

    if runtime_id != "custom" {
        store.pin_runtime(&runtime_id);
    }
    match speech_backend.load_model(config) {
        Ok(info_snap) => {
            info!(
                model = %found_key,
                device = ?info_snap.active_device,
                "Auto-loaded local speech model"
            );
            Ok(())
        }
        Err(err) => {
            warn!(model = %found_key, "Auto-discovery model load did not succeed: {err}");
            Err(err.to_string())
        }
    }
}

/// Check `paths.log_dir` for a previous-session GPU runtime crash log not yet marked `.offered`
/// (`a03-cpu-runtime-offer-after-crash`).
#[must_use]
pub fn detect_gpu_crash_offer(paths: &AppPaths, settings: &AppSettings) -> Option<GpuCrashOffer> {
    // Only offer if the user is not already on explicit CPU mode.
    let device_str =
        catalog::selected_device_for_backend(settings, &settings.speech.selected_model);
    if device_str.eq_ignore_ascii_case("cpu") {
        return None;
    }

    let crash_log = find_latest_crash_log(&paths.log_dir)?;
    let raw = fs::read_to_string(&crash_log).ok()?;

    // Check if the crash log references a module inside the speech runtimes directory or a GPU DLL.
    let runtimes_norm = paths.runtimes_dir.to_string_lossy().to_ascii_lowercase();
    let lower = raw.to_ascii_lowercase();
    let references_runtime = (!runtimes_norm.is_empty() && lower.contains(&runtimes_norm))
        || lower.contains("nemo_speech_asr_c")
        || lower.contains("ggml-cuda")
        || lower.contains("ggml-vulkan")
        || lower.contains("cublas")
        || lower.contains("cudart");

    if !references_runtime {
        return None;
    }

    let crash_module = extract_crash_field(&raw, &["module:", "faulting module:", "crash_module:"])
        .unwrap_or_else(|| "nemo_speech_asr_c (GPU runtime)".to_owned());
    let crash_time = extract_crash_field(&raw, &["time:", "timestamp:", "crash_time:"])
        .unwrap_or_else(|| {
            fs::metadata(&crash_log)
                .and_then(|m| m.modified())
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_else(|_| "previous session".to_owned())
        });

    let fingerprint = crash_offer_fingerprint(&crash_time, &crash_module);
    let offered_path = offered_marker_path(&crash_log);
    if let Ok(existing_marker) = fs::read_to_string(&offered_path)
        && existing_marker.trim() == fingerprint
    {
        // Already offered for this exact crash (`a03-cpu-runtime-offer-after-crash`).
        return None;
    }

    Some(GpuCrashOffer {
        crash_log_path: crash_log,
        crash_module: crash_module.clone(),
        crash_time,
        message: format!(
            "RustyWhisper detected that the GPU speech runtime ({crash_module}) crashed in the previous session. Switch to the CPU runtime for stability?"
        ),
    })
}

/// Record `<crash_log>.offered` so the same crash is never offered again on subsequent launches.
pub fn mark_gpu_crash_offered(offer: &GpuCrashOffer) -> std::io::Result<()> {
    let offered_path = offered_marker_path(&offer.crash_log_path);
    let fingerprint = crash_offer_fingerprint(&offer.crash_time, &offer.crash_module);
    fs::write(offered_path, format!("{fingerprint}\n"))
}

fn offered_marker_path(crash_log: &Path) -> PathBuf {
    let mut os = crash_log.as_os_str().to_os_string();
    os.push(".offered");
    PathBuf::from(os)
}

fn crash_offer_fingerprint(crash_time: &str, crash_module: &str) -> String {
    format!("{}|{}", crash_time.trim(), crash_module.trim())
}

fn find_latest_crash_log(log_dir: &Path) -> Option<PathBuf> {
    let direct = log_dir.join("crash.log");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(log_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if (name.starts_with("crash") || name.ends_with(".crash.log"))
            && !name.ends_with(".offered")
        {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
                best = Some((mtime, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn extract_crash_field(content: &str, prefixes: &[&str]) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        for prefix in prefixes {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let offset = trimmed.len() - rest.len();
                let value = trimmed[offset..].trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

/// Download a component (runtime or speech model), enforcing HF access policy and emitting
/// `"download:progress"` events via `emitter`.
#[allow(clippy::too_many_arguments)]
pub fn start_component_download(
    component_id: &str,
    hf_consent_accepted: bool,
    hf_policy: HfAccessPolicy,
    paths: AppPaths,
    store: ComponentStore,
    cancel: PlatformCancelToken,
    emitter: Arc<dyn EventEmitter>,
) -> DownloadComponentResult {
    let canonical = normalize_component_id(component_id).to_owned();
    let platform = catalog::PlatformTag::current().unwrap_or(catalog::PlatformTag::WinAmd64);

    // Case 1: Pinned runtime component from COMPONENT_CATALOG.
    if let Some(entry) = catalog::find_component_entry(&canonical, platform) {
        if let Err(reason) = store.check_runtime_change(entry) {
            return DownloadComponentResult {
                started: false,
                status: "unavailable".into(),
                message: reason.into(),
            };
        }
        if !entry.is_published() {
            return DownloadComponentResult {
                started: false,
                status: "unavailable".to_owned(),
                message: format!(
                    "{} does not have a published archive for this platform yet.",
                    entry.display_name
                ),
            };
        }
        let archive = entry.archives[0];
        let is_hf = archive.url.contains("huggingface.co");
        if is_hf && let Some(blocked) = check_hf_consent(hf_policy, hf_consent_accepted) {
            return blocked;
        }

        let id_emit = component_id.to_owned();
        let comp_id = entry.component_id.to_owned();
        let display_name = entry.display_name.to_owned();
        let version = entry.version.to_owned();
        let platform_str = platform.as_str().to_owned();
        let url = archive.url.to_owned();
        let archive_name = archive.name.to_owned();
        let expected_size = archive.size_bytes;
        let expected_sha = archive.sha256.to_owned();

        let Some(download) = store.begin_runtime_download(&canonical, &cancel) else {
            return DownloadComponentResult {
                started: false,
                status: "busy".into(),
                message: "This runtime is already downloading.".into(),
            };
        };
        emitter.emit(
            "download:progress",
            json!({
                "id": id_emit,
                "bytesDownloaded": 0u64,
                "totalBytes": expected_size,
                "percent": 0u8,
                "status": "downloading",
                "message": format!("Starting download for {display_name}…"),
            }),
        );

        if let Err(err) = std::thread::Builder::new()
            .name(format!("ow-dl-{comp_id}"))
            .spawn(move || {
                let transfer = match ReqwestHttpTransfer::new() {
                    Ok(t) => t,
                    Err(err) => {
                        drop(download);
                        emit_download_error(&emitter, &id_emit, expected_size, &err.to_string());
                        return;
                    }
                };
                let manifest = ComponentManifest {
                    component_id: comp_id.clone(),
                    version,
                    platform: platform_str,
                    component_api: catalog::COMPONENT_API_VERSION,
                    archive_sha256: Some(expected_sha.clone()),
                };
                let res = store.install_from_archive(
                    &transfer,
                    &manifest,
                    &url,
                    &archive_name,
                    expected_size,
                    &expected_sha,
                    download.token(),
                    |phase, done, total| {
                        let pct = if total > 0 {
                            ((done as f64 / total as f64) * 100.0).round().clamp(0.0, 100.0) as u8
                        } else {
                            0
                        };
                        let status = match phase {
                            DownloadPhase::Downloading => "downloading",
                            DownloadPhase::Verifying => "verifying",
                            DownloadPhase::Extracting => "extracting",
                        };
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": id_emit,
                                "bytesDownloaded": done,
                                "totalBytes": total,
                                "percent": pct,
                                "status": status,
                                "message": format!("{status} {display_name} ({pct}%)"),
                            }),
                        );
                    },
                );
                drop(download);
                match res {
                    Ok(ChangeOutcome::Done) => {
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": id_emit,
                                "bytesDownloaded": expected_size,
                                "totalBytes": expected_size,
                                "percent": 100u8,
                                "status": "installed",
                                "message": format!("{display_name} installed and verified."),
                            }),
                        );
                    }
                    Ok(ChangeOutcome::StagedForRestart) => {
                        emitter.emit(
                            "download:progress",
                            json!({
                                "id": id_emit,
                                "bytesDownloaded": expected_size,
                                "totalBytes": expected_size,
                                "percent": 100u8,
                                "status": "staged",
                                "message": format!("{display_name} staged — restart RustyWhisper to activate."),
                            }),
                        );
                    }
                    Err(err) => {
                        emit_download_error(&emitter, &id_emit, expected_size, &err.to_string());
                    }
                }
            })
        {
            return DownloadComponentResult {
                started: false,
                status: "error".into(),
                message: format!("Could not start download worker: {err}"),
            };
        }

        return DownloadComponentResult {
            started: true,
            status: "downloading".to_owned(),
            message: format!("Started verified download of {}.", entry.display_name),
        };
    }

    // Case 2: Speech model from SPEECH_MODELS (hosted on Hugging Face).
    if let Some(model) = catalog::find_speech_model(&canonical) {
        if let Some(blocked) = check_hf_consent(hf_policy, hf_consent_accepted) {
            return blocked;
        }
        if model.artifacts.is_empty() {
            return DownloadComponentResult {
                started: false,
                status: "unavailable".to_owned(),
                message: format!("{} has no downloadable artifacts configured.", model.label),
            };
        }

        let id_emit = component_id.to_owned();
        let model_key = model.key.to_owned();
        let model_label = model.label.to_owned();
        let total_size: u64 = model.artifacts.iter().map(|a| a.size_bytes).sum();
        let artifacts: Vec<(String, String, String, u64)> = model
            .artifacts
            .iter()
            .map(|a| {
                (
                    a.name.to_owned(),
                    a.url.to_owned(),
                    a.sha256.to_owned(),
                    a.size_bytes,
                )
            })
            .collect();

        emitter.emit(
            "download:progress",
            json!({
                "id": id_emit,
                "bytesDownloaded": 0u64,
                "totalBytes": total_size,
                "percent": 0u8,
                "status": "downloading",
                "message": format!("Starting download for {model_label}…"),
            }),
        );

        if let Err(err) = std::thread::Builder::new()
            .name(format!("ow-dl-{model_key}"))
            .spawn(move || {
                let transfer = match ReqwestHttpTransfer::new() {
                    Ok(t) => t,
                    Err(err) => {
                        emit_download_error(&emitter, &id_emit, total_size, &err.to_string());
                        return;
                    }
                };
                let downloader = VerifiedDownloader::new(&transfer);
                let model_dir = paths.models_dir.join(&model_key);
                let mut completed_before = 0u64;

                for (name, url, sha, size) in &artifacts {
                    let dest = model_dir.join(name);
                    let res = downloader.download_file(
                        url,
                        &dest,
                        *size,
                        sha,
                        &cancel,
                        &DownloadOptions::default(),
                        |phase, done, _art_total| {
                            let overall = completed_before.saturating_add(done).min(total_size);
                            let pct = if total_size > 0 {
                                ((overall as f64 / total_size as f64) * 100.0)
                                    .round()
                                    .clamp(0.0, 100.0) as u8
                            } else {
                                0
                            };
                            let status = match phase {
                                DownloadPhase::Downloading => "downloading",
                                DownloadPhase::Verifying => "verifying",
                                DownloadPhase::Extracting => "extracting",
                            };
                            emitter.emit(
                                "download:progress",
                                json!({
                                    "id": id_emit,
                                    "bytesDownloaded": overall,
                                    "totalBytes": total_size,
                                    "percent": pct,
                                    "status": status,
                                    "message": format!("{status} {model_label} ({pct}%)"),
                                }),
                            );
                        },
                    );
                    if let Err(err) = res {
                        emit_download_error(&emitter, &id_emit, total_size, &err.to_string());
                        return;
                    }
                    completed_before = completed_before.saturating_add(*size);
                }

                let meta = json!({ "key": model_key });
                let _ = fs::write(
                    model_dir.join(MODEL_INSTALLED_FILE),
                    serde_json::to_string_pretty(&meta).unwrap_or_default(),
                );
                emitter.emit(
                    "download:progress",
                    json!({
                        "id": id_emit,
                        "bytesDownloaded": total_size,
                        "totalBytes": total_size,
                        "percent": 100u8,
                        "status": "installed",
                        "message": format!("{model_label} downloaded and verified."),
                    }),
                );
            })
        {
            return DownloadComponentResult {
                started: false,
                status: "error".into(),
                message: format!("Could not start download worker: {err}"),
            };
        }

        return DownloadComponentResult {
            started: true,
            status: "downloading".to_owned(),
            message: format!("Started verified download of {}.", model.label),
        };
    }

    DownloadComponentResult {
        started: false,
        status: "error".to_owned(),
        message: format!("Unknown component or speech model: {component_id}"),
    }
}

fn check_hf_consent(
    policy: HfAccessPolicy,
    hf_consent_accepted: bool,
) -> Option<DownloadComponentResult> {
    let blocked = ow_platform::speech_hub::authorize(
        policy,
        std::env::var("HF_HUB_OFFLINE").ok().as_deref(),
        hf_consent_accepted,
    )
    .err()?;
    Some(DownloadComponentResult {
        started: false,
        status: blocked.status.into(),
        message: blocked.message.into(),
    })
}

fn emit_download_error(emitter: &Arc<dyn EventEmitter>, id: &str, total: u64, msg: &str) {
    emitter.emit(
        "download:progress",
        json!({
            "id": id,
            "bytesDownloaded": 0u64,
            "totalBytes": total,
            "percent": 0u8,
            "status": "error",
            "message": msg,
        }),
    );
}

/// Remove a runtime component (respecting restart-staged removal when loaded) or a local model.
pub fn remove_component_by_id(
    component_id: &str,
    paths: &AppPaths,
    store: &ComponentStore,
) -> RemoveComponentResult {
    let canonical = normalize_component_id(component_id);

    // Check if it's a speech model directory first.
    if let Some(model) = catalog::find_speech_model(canonical) {
        let model_dir = paths.models_dir.join(model.key);
        if !model_dir.exists() {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: format!("Model '{}' is not installed.", model.label),
            };
        }
        return match fs::remove_dir_all(&model_dir) {
            Ok(()) => RemoveComponentResult {
                removed: true,
                restart_required: false,
                message: format!("Removed {} from local storage.", model.label),
            },
            Err(err) => RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: format!("Failed to remove {}: {err}", model.label),
            },
        };
    }

    // Otherwise treat as a native runtime component via ComponentStore.
    let entry =
        catalog::PlatformTag::current().and_then(|p| catalog::find_component_entry(canonical, p));
    if let Err(reason) = entry
        .ok_or("Unknown runtime for this platform.")
        .and_then(|entry| store.check_runtime_change(entry))
    {
        return RemoveComponentResult {
            removed: false,
            restart_required: entry.is_some()
                && store.staged_change(canonical) != StagedChange::None,
            message: reason.into(),
        };
    }
    match store.uninstall(canonical) {
        Ok(ChangeOutcome::Done) => RemoveComponentResult {
            removed: true,
            restart_required: false,
            message: format!("Removed component '{canonical}'."),
        },
        Ok(ChangeOutcome::StagedForRestart) => RemoveComponentResult {
            removed: true,
            restart_required: true,
            message: format!(
                "Scheduled removal of '{canonical}' on next restart (active runtime is never unloaded mid-process)."
            ),
        },
        Err(err) => RemoveComponentResult {
            removed: false,
            restart_required: false,
            message: format!("Failed to remove component '{canonical}': {err}"),
        },
    }
}

/// Adopt existing `NeMo-Speech.cpp` runtimes and `.gguf` models via [`ComponentAdopter`].
pub fn adopt_existing_from_dir(
    source_dir: &str,
    paths: &AppPaths,
    store: &ComponentStore,
    cancel: &PlatformCancelToken,
) -> AdoptModelsResult {
    let mut roots = Vec::new();
    let trimmed = source_dir.trim();
    if !trimmed.is_empty() {
        roots.push(PathBuf::from(trimmed));
    } else {
        // Default search roots: sibling legacy FioriVoce / OpenWhisper local data dirs.
        if let Some(parent) = paths.local_app_dir.parent() {
            let legacy = parent.join(AppIdentity::fiorivoce_legacy().data_dir_name);
            if legacy.is_dir() && legacy != paths.local_app_dir {
                roots.push(legacy);
            }
        }
    }

    if roots.is_empty() {
        return AdoptModelsResult {
            adopted_runtimes: 0,
            adopted_models: 0,
            warnings: vec![
                "No external source directory provided or found for adoption.".to_owned(),
            ],
        };
    }

    let adopter = ComponentAdopter::new(store.clone(), &paths.models_dir, roots);
    let discovered = adopter.discover();
    let platform_str = catalog::PlatformTag::current()
        .map(catalog::PlatformTag::as_str)
        .unwrap_or("win_amd64");

    let mut adopted_runtimes = 0usize;
    let mut adopted_models = 0usize;
    let mut warnings = Vec::new();

    for comp in discovered.components {
        match adopter.adopt_component_from(
            &comp.component_id,
            &comp.source_dir,
            &comp.version,
            platform_str,
            cancel,
        ) {
            Ok(_) => adopted_runtimes += 1,
            Err(err) => warnings.push(format!(
                "Could not adopt runtime '{}': {err}",
                comp.component_id
            )),
        }
    }

    for model in discovered.models {
        match adopter.adopt_model_from(
            &model.model_key,
            &model.source_dir,
            &model.artifacts,
            cancel,
        ) {
            Ok(()) => adopted_models += 1,
            Err(err) => warnings.push(format!(
                "Could not adopt model '{}': {err}",
                model.model_key
            )),
        }
    }

    if adopted_runtimes == 0 && adopted_models == 0 && warnings.is_empty() {
        warnings.push("No new adoptable runtimes or verified models were found.".to_owned());
    }

    AdoptModelsResult {
        adopted_runtimes,
        adopted_models,
        warnings,
    }
}

#[must_use]
pub fn parse_device_preference(raw: &str) -> DevicePreference {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cpu" => DevicePreference::Cpu,
        "cuda" => DevicePreference::Cuda,
        "vulkan" => DevicePreference::Vulkan,
        "metal" => DevicePreference::Metal,
        _ => DevicePreference::Auto,
    }
}
