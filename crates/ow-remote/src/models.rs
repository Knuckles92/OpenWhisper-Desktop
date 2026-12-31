//! One-shot paired model management. Catalog and progress shapes follow
//! services/remote_asr/{service,model_management,dependencies}.py.
use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::record_browser::pairing_scope;
use crate::{ClientPairing, RemoteConnectOptions, RemoteConnection, RemoteError};

mod inventory;
mod jobs;
pub use inventory::Inventory;
pub use jobs::{JobKind, ModelJobs, Transfer};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Dependency {
    pub device: String,
    pub label: String,
    pub installed: bool,
    pub ready: bool,
    pub installable: bool,
    pub update_required: bool,
    pub update_available: bool,
    pub reason: String,
    pub download_bytes: u64,
    #[serde(skip)]
    pub component: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Model {
    pub family: String,
    pub model: String,
    pub label: String,
    pub cached: bool,
    pub runtime_ready: bool,
    pub download_size: String,
    pub selected_device: String,
    pub dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Job {
    pub state: String,
    pub family: String,
    pub model: String,
    pub label: String,
    pub device: String,
    pub done: u64,
    pub total: u64,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Engine {
    pub family: String,
    pub model: String,
    pub label: String,
    pub device: String,
    pub compute_type: String,
    pub available: bool,
    pub gpu: String,
    pub memory_mib: u64,
}

impl Engine {
    /// Extract only the host's reported display fields. runtime.selected describes
    /// saved preferences, which can differ from the running engine after fallback.
    #[must_use]
    pub fn from_report(engine: &Value, runtime: &Value) -> Self {
        let text = |key: &str| engine[key].as_str().unwrap_or_default().trim();
        let active = |key: &str| match text(key) {
            s if s.eq_ignore_ascii_case("auto") => String::new(),
            s => s.to_ascii_lowercase(),
        };
        let gpu = &runtime["gpu"];
        let label = match text("label") {
            "" => text("model"),
            label => label,
        };
        Self {
            family: text("family").into(),
            model: text("model").into(),
            label: label.into(),
            device: active("device"),
            compute_type: active("compute_type"),
            available: engine["available"] == true,
            gpu: gpu["name"].as_str().unwrap_or_default().trim().into(),
            memory_mib: gpu["total_mib"].as_u64().unwrap_or_default(),
        }
    }
}

/// Only display fields cross IPC. Component paths, URLs and pairing details
/// must stay on the host, including when talking to an older Python service.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ModelCatalog {
    pub scope: String,
    pub host: String,
    pub models: Vec<Model>,
    pub engine_by_backend: BTreeMap<String, String>,
    pub download: Job,
    pub installation: Job,
    pub engine: Engine,
    pub engine_loading: bool,
    pub can_select: bool,
    pub can_install_runtime: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ModelRequest {
    ModelCatalog {
        scope: Option<String>,
    },
    DownloadModel {
        scope: String,
        family: String,
        model: String,
    },
    InstallRuntime {
        scope: String,
        family: String,
        model: String,
        device: String,
    },
    SelectModel {
        scope: String,
        family: String,
        model: String,
        device: Option<String>,
    },
}

fn problem(message: &str) -> RemoteError {
    RemoteError::InvalidInput(message.to_owned())
}

impl ModelRequest {
    fn fields(&self) -> (Option<&str>, &'static str, Value) {
        match self {
            Self::ModelCatalog { scope } => (scope.as_deref(), "model_catalog", json!({})),
            Self::DownloadModel {
                scope,
                family,
                model,
            } => (
                Some(scope),
                "download_model",
                json!({ "family": family, "model": model }),
            ),
            Self::InstallRuntime {
                scope,
                family,
                model,
                device,
            } => (
                Some(scope),
                "install_runtime",
                json!({ "family": family, "model": model, "device": device }),
            ),
            Self::SelectModel {
                scope,
                family,
                model,
                device,
            } => {
                let mut fields = json!({ "family": family, "model": model });
                if let Some(device) = device {
                    fields["device"] = json!(device);
                }
                (Some(scope), "select_model", fields)
            }
        }
    }

    /// A lost reply may already have started a job or changed every client's
    /// engine. Reconcile with a fresh catalog, never replay a write.
    pub async fn run(
        &self,
        pairing: &ClientPairing,
        token: &str,
        options: RemoteConnectOptions,
    ) -> Result<Option<ModelCatalog>, RemoteError> {
        let (expected, op, fields) = self.fields();
        let scope = pairing_scope(pairing);
        if expected.is_some_and(|s| s != scope) {
            return Err(problem(
                "The paired host changed. Close this window and open Manage host models again.",
            ));
        }
        let conn = RemoteConnection::connect(pairing, token, options).await?;
        let caps = &conn.ready()["capabilities"];
        match caps.get("model_management") {
            None => {
                return Err(problem(
                    "Update RustyWhisper on the host to manage its models remotely.",
                ));
            }
            Some(Value::Bool(true)) => {}
            _ => {
                return Err(problem(
                    "Model management is disabled on the host. Enable it in Settings → Remote engine there.",
                ));
            }
        }
        if fields.get("device").is_some() && caps["runtime_installation"] != true {
            return Err(problem(
                "Update RustyWhisper on the host to install runtimes and choose a model's device remotely.",
            ));
        }
        let timeout = if op == "select_model" { 250 } else { 30 };
        let result = conn
            .request(op, fields, &[], Some(Duration::from_secs(timeout)))
            .await?;
        if op != "model_catalog" {
            return Ok(None);
        }
        ModelCatalog::read(scope, pairing.name_for(""), conn.ready(), &result).map(Some)
    }
}

impl ModelCatalog {
    fn read(
        scope: String,
        host: String,
        ready: &Value,
        result: &Value,
    ) -> Result<Self, RemoteError> {
        let Some(items) = result["models"].as_array() else {
            return Err(problem(
                "Update RustyWhisper on the host to read its speech model catalog.",
            ));
        };
        let can_select = result["can_select"] == true;
        let mut models = Vec::new();
        for value in items {
            let mut item: Model = serde_json::from_value(value.clone())
                .map_err(|_| problem("The host sent an unreadable model entry."))?;
            if item.model.is_empty() || item.family.is_empty() {
                continue;
            }
            // Older Python hosts checked Cohere's minimum runtime only in ready.
            if can_select
                && result.get("engine_by_backend").is_none()
                && item.family == "cohere_transcribe"
                && item.cached
                && item.runtime_ready
                && let Some(offered) = ready["models"].as_array()
                && !offered
                    .iter()
                    .any(|m| m["family"] == item.family && m["model"] == item.model)
            {
                item.runtime_ready = false;
                for choice in &mut item.dependencies {
                    choice.ready = false;
                    choice.installable = false;
                    choice.update_required = true;
                    choice.reason = "Check transcribe.cpp in Models & engines on the host. Update RustyWhisper there to manage engine updates from here.".into();
                }
            }
            models.push(item);
        }
        let engine = result.get("engine").unwrap_or(&ready["engine"]);
        let runtime = result.get("runtime").unwrap_or(&ready["runtime"]);
        Ok(Self {
            scope,
            host,
            models,
            engine_by_backend: serde_json::from_value(result["engine_by_backend"].clone())
                .unwrap_or_default(),
            download: serde_json::from_value(result["download"].clone()).unwrap_or_default(),
            installation: serde_json::from_value(result["installation"].clone())
                .unwrap_or_default(),
            engine: Engine::from_report(engine, runtime),
            engine_loading: result["engine_loading"] == true,
            can_select,
            can_install_runtime: result["can_install_runtime"] == true
                && ready["capabilities"]["runtime_installation"] == true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_core::{
        AppSettings, NvidiaGpu,
        catalog::{PlatformTag, component_id as id},
        settings::HfAccessPolicy::{Always, Ask, Never},
    };
    use std::sync::Arc;

    fn inventory(status: &'static str, version: &'static str) -> Inventory {
        Inventory::new(
            &AppSettings::default(),
            PlatformTag::WinAmd64,
            None,
            |component| match component {
                id::ASR_TRANSCRIBE => Some((status, version)),
                "fourier-2b" => Some(("installed", "v1")),
                _ => None,
            },
        )
    }

    #[test]
    fn host_catalog_uses_real_install_state_and_pinned_abi() {
        let old = inventory("installed", "0.5.1-py312");
        let model = old.model("qwen_asr", "fourier-2b").unwrap();
        assert!(model.cached && !model.runtime_ready);
        let dep = model.dependency("cpu").unwrap();
        assert!(dep.installable && dep.update_required && dep.update_available);
        assert!(old.available().is_empty());
        let staged = inventory("staged", "0.6.0-py312");
        let dep = staged
            .model("qwen_asr", "fourier-2b")
            .unwrap()
            .dependency("cpu")
            .unwrap();
        assert!(!dep.ready && !dep.installable && dep.reason.contains("Restart"));

        let inv = inventory("installed", "0.6.0-py312");
        let model = inv.model("qwen_asr", "fourier-2b").unwrap();
        assert_eq!(model.select_device(Some("cuda")).unwrap(), "vulkan");
        assert_eq!(model.select_device(None).unwrap(), "cpu");
        assert!(model.select_device(Some("invalid")).is_err());
        assert_eq!(inv.available().len(), 1);
        assert!(inv.model("parakeet", "fourier-2b").is_err());
        let value = inv.catalog(&ModelJobs::default());
        assert_eq!(value["installation"], json!({}));
        assert_eq!(value["download"], json!({}));
        assert_eq!(value["engine_by_backend"]["qwen_asr"], "transcribe_cpp");
        assert!(!value.to_string().contains("https://"));
    }

    #[test]
    fn gpu_runtime_follows_host_hardware_and_platform() {
        let gpu = NvidiaGpu::new("GTX 1050 Ti", 4096, Some((6, 1)));
        let inventory =
            |platform, gpu| Inventory::new(&AppSettings::default(), platform, gpu, |_| None);
        let device = |inv: Inventory| {
            inv.model("parakeet", "parakeet-v3")
                .unwrap()
                .dependency("cuda")
                .unwrap()
                .clone()
        };
        assert!(!device(inventory(PlatformTag::WinAmd64, None)).installable);
        assert!(!device(inventory(PlatformTag::WinAmd64, Some(&gpu))).installable);
        let linux = device(inventory(PlatformTag::LinuxX86_64, Some(&gpu)));
        assert_eq!(linux.component, id::ASR_NVIDIA_VULKAN);
        assert!(linux.installable);
        let mac = inventory(PlatformTag::DarwinArm64, None);
        assert!(mac.model("qwen_asr", "fourier-2b").is_err());
        let mac = mac.model("parakeet", "parakeet-v3").unwrap();
        assert_eq!(
            mac.dependency("auto").unwrap().component,
            id::ASR_NVIDIA_METAL
        );
        assert!(mac.dependency("cuda").is_err());
    }

    #[test]
    fn claims_are_shared_with_local_downloads_and_never_cross_job_boundaries() {
        let jobs = Arc::new(ModelJobs::default());
        let inv = inventory("available", "");
        let model = inv.model("parakeet", "parakeet-v3").unwrap();
        let next = inv.model("parakeet", "orukeet-v0.1").unwrap();
        assert!(jobs.begin(model, None, Ask, false).is_err());
        assert!(jobs.begin(model, None, Never, false).is_err());
        assert!(jobs.begin(model, None, Always, true).is_err());
        let local = jobs.local(&model.model).unwrap();
        assert!(jobs.begin(model, None, Always, false).is_err());
        drop(local);
        let (reply, worker) = jobs.begin(model, None, Always, false).unwrap();
        let worker = worker.unwrap();
        assert!(jobs.local(&model.model).is_none());
        let (same, duplicate) = jobs.begin(model, None, Always, false).unwrap();
        assert!(duplicate.is_none());
        assert_eq!(reply, same);
        assert!(jobs.begin(next, None, Always, false).is_err());
        worker.progress("downloading", 12, 99);
        assert_eq!(jobs.snapshot().0.done, 12);
        let runtime = jobs
            .begin(model, Some("cpu"), Ask, false)
            .unwrap()
            .1
            .unwrap();
        assert_eq!(runtime.component, id::ASR_NVIDIA_CPU);
        runtime.progress("staged", 99, 99);
        drop(runtime);
        assert_eq!(jobs.snapshot().1.state, "restart_required");

        worker.progress("installed", 99, 99);
        let newer = jobs.begin(next, None, Always, false).unwrap().1.unwrap();
        worker.progress("error", 0, 0);
        drop(worker);
        assert_eq!(jobs.snapshot().0.state, "downloading");
        drop(newer);
        assert_eq!(jobs.snapshot().0.state, "failed");
        assert!(jobs.local(&next.model).is_some());
    }

    #[test]
    fn report_keeps_running_engine_separate_from_saved_auto_and_legacy_omissions() {
        let ready = json!({
            "engine": {"device":"CUDA", "model":"turbo", "label":"Whisper turbo",
                       "compute_type":"float16", "available":true},
            "runtime": {"selected":{"device":"auto","compute_type":"auto"},
                        "gpu":{"name":"Test GPU", "total_mib":12288}}
        });
        let reply = json!({"models": []});
        let catalog = ModelCatalog::read("scope".into(), "host".into(), &ready, &reply).unwrap();
        let current = catalog.engine;
        assert_eq!(current.label, "Whisper turbo");
        assert_eq!(current.device, "cuda");
        assert_eq!(current.compute_type, "float16");
        assert_eq!(current.gpu, "Test GPU");
        assert_eq!(current.memory_mib, 12288);

        let old = Engine::from_report(
            &json!({"label":" ", "model":"legacy", "compute_type":"auto"}),
            &json!({"selected":{"device":"cpu","compute_type":"int8"},
                    "gpu":{"name":false,"total_mib":-1}}),
        );
        assert_eq!(old.label, "legacy");
        assert!(old.device.is_empty() && old.compute_type.is_empty());
        assert!(old.gpu.is_empty() && old.memory_mib == 0);
    }

    #[test]
    fn reconcile_legacy_cohere_without_exposing_extra_wire_fields() {
        let mut reply = json!({"models":[{"family":"cohere_transcribe", "model":"cohere",
            "cached":true, "runtime_ready":true, "path":"private", "dependencies":[
            {"device":"cpu","ready":true,"installable":true,"url":"private"}]}],
            "can_select":true,"can_install_runtime":true, "runtime":{"gpu":{"name":"card","total_mib":8192}}});
        let ready =
            json!({"models":[],"engine":{"device":"CPU","available":true,"status":"private"}});
        let read = |reply: &Value| {
            ModelCatalog::read("scope".into(), "host".into(), &ready, reply).unwrap()
        };
        let catalog = read(&reply);
        assert!(catalog.engine.available);
        assert_eq!(catalog.engine.memory_mib, 8192);
        assert!(!catalog.can_install_runtime);
        assert!(!catalog.models[0].runtime_ready);
        let cpu = &catalog.models[0].dependencies[0];
        assert!(!cpu.ready && !cpu.installable && cpu.update_required);
        assert!(!serde_json::to_string(&catalog).unwrap().contains("private"));
        reply["engine_by_backend"] = json!({"cohere_transcribe":"transcribe_cpp"});
        assert!(read(&reply).models[0].runtime_ready);
    }
}
