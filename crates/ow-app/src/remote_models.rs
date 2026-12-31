//! Connect the host's component store and download events to model management.
use crate::controller::{AppController, ControllerError, ControllerResult, EventEmitter};
use crate::runtime_discovery::{self, DownloadComponentResult};
use ow_core::catalog::PlatformTag;
use ow_remote::RemoteError;
use ow_remote::controls::{Changes, ControlRequest, EngineControls, Runtime, STALE};
use ow_remote::models::{Inventory, ModelCatalog, ModelRequest, Transfer};
use serde_json::{Value, json};
use std::sync::Arc;

struct DownloadEvents {
    transfer: Transfer,
    events: Arc<dyn EventEmitter>,
}

impl EventEmitter for DownloadEvents {
    fn emit(&self, event: &str, payload: Value) {
        let status = payload["status"].as_str().unwrap_or_default();
        if event == "download:progress" {
            self.transfer.progress(
                status,
                payload["bytesDownloaded"].as_u64().unwrap_or(0),
                payload["totalBytes"].as_u64().unwrap_or(0),
            );
        }
        self.events.emit(event, payload);
    }
}

impl AppController {
    fn check_model_pairing(&self, pairing: &ow_remote::ClientPairing) -> ControllerResult<()> {
        let current = ow_remote::load_client_pairing(&json!({
            "remote_engine_client": self.core_settings_snapshot().remote.remote_engine_client
        }));
        if !current.is_some_and(|p| p.same_pairing(pairing)) {
            return Err(ControllerError::InvalidInput(
                "The paired host changed. Open the engine controls again.".into(),
            ));
        }
        Ok(())
    }

    async fn refresh_paired_speech(
        self: &Arc<Self>,
        pairing: &ow_remote::ClientPairing,
    ) -> ControllerResult<()> {
        if self.core_settings_snapshot().speech.selected_model != "remote" {
            return Ok(());
        }
        let ctrl = Arc::clone(self);
        let expected = pairing.clone();
        tokio::task::spawn_blocking(move || {
            let _change = ctrl
                .runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ctrl.check_model_pairing(&expected)?;
            if !ctrl.capture_active()
                && ctrl.core_settings_snapshot().speech.selected_model == "remote"
            {
                ctrl.refresh_speech_pairing();
                ctrl.check_model_pairing(&expected)?;
                let _ = ctrl.speech_router.remote_backend().connect();
                ctrl.emit_remote_status();
                ctrl.emit_ui_event("speech:status", json!(ctrl.get_runtime_status()));
                ctrl.emit_ui_event("openwhisper://settings-updated", json!(ctrl.get_settings()));
            }
            Ok(())
        })
        .await
        .map_err(|err| ControllerError::Busy(err.to_string()))?
    }

    pub async fn remote_engine_request(
        self: &Arc<Self>,
        request: ControlRequest,
    ) -> ControllerResult<Option<EngineControls>> {
        let (pairing, token) = self.load_active_remote_pairing_and_token().ok_or_else(|| {
            ControllerError::InvalidInput("Pair with a host before changing its engine.".into())
        })?;
        if !matches!(request, ControlRequest::Inspect) && self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before changing the host engine.".into(),
            ));
        }
        let result = request
            .run(&pairing, &token, self.remote_options.clone())
            .await?;
        self.check_model_pairing(&pairing)?;
        if result.is_none() {
            self.refresh_paired_speech(&pairing).await?;
        }
        Ok(result)
    }

    pub async fn remote_model_request(
        self: &Arc<Self>,
        request: ModelRequest,
    ) -> ControllerResult<Option<ModelCatalog>> {
        let (pairing, token) = self.load_active_remote_pairing_and_token().ok_or_else(|| {
            ControllerError::InvalidInput("Pair with a host before managing its models.".into())
        })?;
        let selecting = matches!(request, ModelRequest::SelectModel { .. });
        if selecting && self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish recording before changing the host engine.".into(),
            ));
        }
        let result = request
            .run(&pairing, &token, self.remote_options.clone())
            .await?;
        self.check_model_pairing(&pairing)?;
        if selecting {
            self.refresh_paired_speech(&pairing).await?;
        }
        Ok(result)
    }

    pub(crate) fn model_inventory(&self) -> Result<Inventory, RemoteError> {
        let platform = PlatformTag::current().ok_or_else(|| {
            RemoteError::InvalidInput("No published models for this host platform.".into())
        })?;
        let components = self.list_components();
        Ok(Inventory::new(
            &self.core_settings_snapshot(),
            platform,
            ow_platform::gpu::nvidia_gpu(),
            |id| {
                components
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| (c.status.as_str(), c.version.as_str()))
            },
        ))
    }

    pub(crate) fn start_model_transfer(
        &self,
        family: &str,
        model: &str,
        device: Option<&str>,
    ) -> Result<Value, RemoteError> {
        let inventory = self.model_inventory()?;
        let policy = self.core_settings_snapshot().speech.hf_access_policy;
        let offline = std::env::var("HF_HUB_OFFLINE")
            .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"));
        let (reply, transfer) =
            self.model_jobs
                .begin(inventory.model(family, model)?, device, policy, offline)?;
        if let Some(transfer) = transfer {
            let component = transfer.component.clone();
            let result = self.start_tracked_download(&component, false, None, transfer);
            if !result.started {
                let msg = match result.status.as_str() {
                    "offline" => "Downloads are disabled by the host's offline policy.",
                    "consent_required" => {
                        "The host requires download consent. Install this item there first."
                    }
                    _ => "Could not start the download on the host. Check its settings.",
                };
                return Err(RemoteError::InvalidInput(msg.into()));
            }
        }
        Ok(reply)
    }

    pub(crate) fn start_tracked_download(
        &self,
        component: &str,
        consent: bool,
        once_offline_model: Option<&str>,
        transfer: Transfer,
    ) -> DownloadComponentResult {
        if let Err(err) = self.require_local_models() {
            return DownloadComponentResult {
                started: false,
                status: "unavailable".into(),
                message: err.to_string(),
            };
        }
        runtime_discovery::start_component_download(
            component,
            consent,
            ow_core::hf_access::bundled_download_policy(
                self.core_settings_snapshot().speech.hf_access_policy,
                component,
                consent,
                once_offline_model,
            ),
            self.paths.clone(),
            self.component_store.clone(),
            self.root_platform_cancel.clone(),
            Arc::new(DownloadEvents {
                transfer,
                events: self.event_emitter.clone(),
            }),
        )
    }
}

impl AppController {
    pub(crate) fn host_runtime(
        &self,
        inventory: &Inventory,
        model: &str,
        active: Option<&str>,
    ) -> Value {
        let mut state =
            Runtime::for_model(&self.core_settings_snapshot(), inventory, model, active)
                .map(|r| json!(r))
                .unwrap_or_else(|| json!({}));
        state["gpu"] = ow_platform::gpu::nvidia_gpu()
            .map(|g| json!({"name":g.name,"total_mib":g.total_mib}))
            .unwrap_or_else(|| json!({}));
        state
    }

    pub(crate) fn configure_host_runtime(
        &self,
        family: &str,
        model: &str,
        changes: &Changes,
    ) -> Result<(), RemoteError> {
        use ow_engine::backend::ReadyState;
        let busy = || {
            RemoteError::InvalidInput(
                "Finish recording on the host before changing its engine.".into(),
            )
        };
        let _lock = self.runtime_change.try_lock().map_err(|_| busy())?;
        if self.capture_active() {
            return Err(busy());
        }
        let backend = self.speech_router.local_backend();
        let before = backend.runtime_info();
        let stale = || RemoteError::InvalidInput(STALE.into());
        if before.state != ReadyState::Ready || before.model_key.as_deref() != Some(model) {
            return Err(stale());
        }
        let settings = self.core_settings_snapshot();
        let runtime = Runtime::for_model(
            &settings,
            &self.model_inventory()?,
            model,
            before.active_device.map(|d| d.label()),
        )
        .ok_or_else(stale)?;
        if runtime.family != family {
            return Err(stale());
        }
        let updated = runtime.apply(&settings, changes)?;
        let reload = changes.device.is_some()
            && before.requested_device
                != runtime_discovery::parse_device_preference(
                    &ow_core::catalog::selected_device_for_backend(&updated, family),
                );
        // The host serves its local engine even if its own dictation uses a
        // different route. A client cannot reroute that computer's speech.
        let load = |saved: &ow_core::AppSettings| {
            let mut local = saved.clone();
            local.speech.selected_model = family.into();
            local
                .speech
                .local_asr_models
                .insert(family.into(), model.into());
            let loaded = runtime_discovery::auto_discover_and_load_runtime(
                &self.paths,
                &self.component_store,
                &local,
                &backend,
            );
            let info = backend.runtime_info();
            loaded.is_ok()
                && info.state == ReadyState::Ready
                && info.model_key.as_deref() == Some(model)
                && info.requested_device
                    == runtime_discovery::parse_device_preference(
                        &ow_core::catalog::selected_device_for_backend(&local, family),
                    )
        };
        let style = changes.transcript_style.as_deref().map(|s| s == "clean");
        let defaults = changes.language.is_some() || style.is_some();
        let _reload = reload.then(|| self.servers().engine_updates.begin_reload());
        if reload {
            if !load(&updated) {
                load(&settings);
                return Err(RemoteError::InvalidInput(
                    "The host could not load that device. Check its runtime.".into(),
                ));
            }
        } else if defaults {
            backend
                .set_defaults(before.generation, changes.language.as_deref(), style)
                .map_err(|_| {
                    RemoteError::InvalidInput(
                        "The host could not apply these engine settings.".into(),
                    )
                })?;
        }
        // Merge only the requested fields into the latest settings. If
        // persistence fails, restore the worker's previous defaults as well.
        let saved = self.commit_core_settings(|current| Ok(runtime.apply(current, changes)?));
        if saved.is_err() {
            if reload {
                load(&settings);
            } else if defaults {
                let _ = backend.set_defaults(
                    before.generation,
                    changes
                        .language
                        .as_ref()
                        .map(|_| runtime.selected.language.as_str()),
                    style.map(|_| runtime.selected.transcript_style == "clean"),
                );
            }
        }
        if saved.is_ok()
            && (settings.speech.local_asr_language != updated.speech.local_asr_language
                || settings.speech.transcript_style != updated.speech.transcript_style)
        {
            self.servers().remote_defaults_changed();
        }
        self.emit_ui_event("speech:status", json!(self.get_runtime_status()));
        saved.map_err(|_| {
            RemoteError::InvalidInput("The host could not save its engine settings.".into())
        })
    }
}
