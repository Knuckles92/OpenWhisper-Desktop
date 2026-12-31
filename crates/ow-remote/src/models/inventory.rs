use ow_core::{
    AppSettings,
    catalog::{self, PlatformTag, component_id as id},
};
use serde_json::{Value, json};

use super::{Dependency, Model, ModelJobs, problem};
use crate::{RemoteError, wire::HostModelInfo};

/// A snapshot of the host's published speech choices. Never accept a component
/// identifier or URL supplied by a client as an installation target.
pub struct Inventory {
    models: Vec<Model>,
}

impl Inventory {
    pub fn new<'a>(
        settings: &AppSettings,
        platform: PlatformTag,
        gpu: Option<&ow_core::NvidiaGpu>,
        component: impl Fn(&str) -> Option<(&'a str, &'a str)>,
    ) -> Self {
        let host = catalog::HostCapabilities {
            platform: Some(platform),
            nvidia_gpu: gpu.map(ow_core::NvidiaGpu::to_info),
            ..Default::default()
        };
        let mut models = Vec::new();
        for spec in catalog::SPEECH_MODELS {
            let family = spec.backend;
            let unified = catalog::uses_transcribe_cpp(family);
            let mac = platform == PlatformTag::DarwinArm64;
            let selected = catalog::selected_device_for_backend(settings, family);
            let gpu_runtime = if mac {
                id::ASR_NVIDIA_METAL
            } else if selected == "vulkan"
                || (component(id::ASR_NVIDIA_VULKAN).is_some_and(|c| c.0 == "installed")
                    && !component(id::ASR_NVIDIA_CUDA).is_some_and(|c| c.0 == "installed"))
            {
                id::ASR_NVIDIA_VULKAN
            } else {
                catalog::nvidia_gpu_runtime(&host)
            };
            let mut dependencies = Vec::new();
            for (device, runtime) in [
                ("cpu", id::ASR_NVIDIA_CPU),
                (if mac { "auto" } else { "cuda" }, gpu_runtime),
            ] {
                if family == "moonshine" && device != "cpu" {
                    continue;
                }
                let runtime = if unified { id::ASR_TRANSCRIBE } else { runtime };
                let Some(entry) =
                    catalog::find_component_entry(runtime, platform).filter(|e| e.is_published())
                else {
                    continue;
                };
                let (status, version) = component(runtime).unwrap_or_default();
                let installed = status == "installed";
                let pending = matches!(status, "staged" | "pending_removal");
                // The Rust transcribe.cpp loader requires its matching ABI.
                let version = version.split('-').next().unwrap_or_default();
                let pinned = entry.version.split('-').next().unwrap_or_default();
                let unavailable = if runtime == id::ASR_NVIDIA_CUDA && gpu.is_none() {
                    "No NVIDIA GPU detected on the host. Check the driver or choose CPU."
                } else if runtime == id::ASR_NVIDIA_CUDA
                    && gpu
                        .and_then(|g| g.compute_capability)
                        .is_some_and(|c| c < catalog::CUDA_MIN_COMPUTE_CAPABILITY)
                {
                    "This runtime requires an NVIDIA Turing or newer GPU. Choose CPU."
                } else {
                    ""
                };
                let update_available =
                    installed && !version.is_empty() && version != pinned && unavailable.is_empty();
                let update_required = unified && update_available;
                let reason = if pending {
                    "Restart RustyWhisper on the host to finish the runtime change."
                } else if update_required {
                    "Install the matching transcribe.cpp runtime on the host before using this model."
                } else {
                    unavailable
                };
                dependencies.push(Dependency {
                    device: device.into(),
                    component: runtime.into(),
                    label: entry.display_name.into(),
                    installed,
                    ready: installed && reason.is_empty(),
                    installable: !pending
                        && unavailable.is_empty()
                        && (!installed || update_available),
                    download_bytes: entry.download_bytes(),
                    update_available,
                    update_required,
                    reason: reason.into(),
                });
            }
            if dependencies.is_empty() {
                continue;
            }
            let automatic = if selected == "auto" {
                catalog::auto_device(family, &host)
            } else {
                selected.as_str()
            };
            let preferred = match automatic {
                "vulkan" => "cuda",
                "metal" => "auto",
                name => name,
            };
            let device = dependencies
                .iter()
                .find(|d| d.device == preferred && (selected != "auto" || d.ready))
                .or_else(|| dependencies.iter().find(|d| d.ready))
                .unwrap_or(&dependencies[0]);
            let bytes: u64 = spec.artifacts.iter().map(|a| a.size_bytes).sum();
            let download_size = if bytes >= 1_000_000_000 {
                format!("{:.1} GB", bytes as f64 / 1e9)
            } else {
                format!("{} MB", bytes.div_ceil(1_000_000))
            };
            models.push(Model {
                family: family.into(),
                model: spec.key.into(),
                label: spec.label.into(),
                cached: component(spec.key).is_some_and(|c| c.0 == "installed"),
                runtime_ready: device.ready,
                download_size,
                selected_device: device.device.clone(),
                dependencies,
            });
        }
        Self { models }
    }

    pub fn model(&self, family: &str, model: &str) -> Result<&Model, RemoteError> {
        self.models
            .iter()
            .find(|m| m.family == family && m.model == model)
            .ok_or_else(|| problem("Choose a speech model from the host's catalog."))
    }

    pub fn available(&self) -> Vec<HostModelInfo> {
        self.models
            .iter()
            .filter(|m| m.cached && m.runtime_ready)
            .map(|m| HostModelInfo {
                family: m.family.clone(),
                model: m.model.clone(),
                label: m.label.clone(),
            })
            .collect()
    }

    pub fn catalog(&self, jobs: &ModelJobs) -> Value {
        let engines: std::collections::BTreeMap<_, _> = self
            .models
            .iter()
            .map(|m| {
                (
                    &m.family,
                    if catalog::uses_transcribe_cpp(&m.family) {
                        "transcribe_cpp"
                    } else {
                        "nemo_speech"
                    },
                )
            })
            .collect();
        let (download, installation) = jobs.snapshot();
        let status = |job: super::Job| {
            if job.state.is_empty() {
                json!({})
            } else {
                json!(job)
            }
        };
        json!({"models": self.models, "engine_by_backend": engines, "can_select":true,
            "can_install_runtime":true, "download":status(download), "installation":status(installation)})
    }
}

impl Model {
    pub fn dependency(&self, device: &str) -> Result<&Dependency, RemoteError> {
        self.dependencies
            .iter()
            .find(|d| d.device == device)
            .ok_or_else(|| problem("Choose a device from the host's runtime choices."))
    }

    pub fn select_device(&self, device: Option<&str>) -> Result<&str, RemoteError> {
        if !self.cached {
            return Err(problem("Download the model on the host first."));
        }
        let dep = self.dependency(device.unwrap_or(&self.selected_device))?;
        if !dep.ready {
            return Err(problem(
                "Install the selected device's runtime on the host first.",
            ));
        }
        Ok(match (dep.device.as_str(), dep.component.as_str()) {
            ("cuda", id::ASR_TRANSCRIBE | id::ASR_NVIDIA_VULKAN) => "vulkan",
            ("auto", id::ASR_NVIDIA_METAL) => "metal",
            _ => &dep.device,
        })
    }
}
