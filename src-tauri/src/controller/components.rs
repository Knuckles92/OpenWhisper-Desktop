//! Installed speech components, downloads and diagnostics.

use super::*;

use ow_audio::input_preferences::InputPreferences;

pub(super) fn directory_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(directory_size_bytes(&entry.path()));
        }
    }
    total
}

pub(crate) fn input_preferences(s: &AppSettings) -> InputPreferences {
    InputPreferences::read(
        s.audio.audio_input_device.as_ref(),
        &s.audio.audio_input_priority,
    )
}

impl AppController {
    #[must_use]
    pub fn get_diagnostics(&self) -> DiagnosticsSummary {
        let app = self.app_info();
        let cred_status = self.credential_store.status();
        let components = self.list_components();
        let installed_components: Vec<String> = components
            .iter()
            .filter(|c| c.usable())
            .map(|c| c.id.clone())
            .collect();
        let staged_restarts_pending = components.iter().filter(|c| c.restart_required).count();
        let db_bytes = std::fs::metadata(self.paths.database_file()).map_or(0, |m| m.len());
        let db_size_mb = ((db_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
        let runtime_ready = self.speech_scheduler.runtime_info().state == ReadyState::Ready;

        DiagnosticsSummary {
            version: app.version,
            platform: app.platform,
            packaged: crate::bootstrap::is_packaged_install(None),
            data_root: self.paths.data_dir.display().to_string(),
            db_size_mb,
            database_open: self.database.is_open(),
            schema_version: self.database.schema_version().unwrap_or(0),
            runtime_ready,
            staged_restarts_pending,
            credential_backend: cred_status.backend_name,
            credential_available: cred_status.available,
            installed_components,
            pending_update_error: self.pending_update_error(),
            bootstrap_warnings: self.bootstrap_report.warnings.clone(),
        }
    }

    #[must_use]
    pub fn list_components(&self) -> Vec<UiComponentInfo> {
        if self.client_only() {
            return Vec::new();
        }
        runtime_discovery::list_all_components(
            &self.paths,
            &self.component_store,
            &self.core_settings_snapshot(),
        )
    }

    #[must_use]
    pub fn download_profiles(&self) -> Vec<ow_core::download_profiles::DownloadProfile> {
        if self.client_only() {
            return Vec::new();
        }
        let loaded = self.speech_router.local_backend().runtime_info().model_key;
        ow_core::download_profiles::profiles(
            &self.core_settings_snapshot(),
            loaded.as_deref(),
            catalog::PlatformTag::current(),
        )
    }

    pub fn open_download_link(
        &self,
        id: &str,
        kind: ow_core::download_profiles::LinkKind,
    ) -> ControllerResult<()> {
        let link = self
            .download_profiles()
            .into_iter()
            .find(|profile| profile.id == id)
            .and_then(|profile| profile.links.into_iter().find(|link| link.kind == kind))
            .ok_or_else(|| ControllerError::NotFound("This catalog link is unavailable.".into()))?;
        let url = crate::adapters::OsLinkOpener::validate_http_url(&link.url)
            .map_err(ControllerError::InvalidInput)?;
        self.link_opener
            .open_url(&url)
            .map_err(ControllerError::InvalidInput)
    }

    pub fn download_component(
        &self,
        component_id: &str,
        hf_consent_accepted: bool,
    ) -> DownloadComponentResult {
        self.download_with_consent(component_id, hf_consent_accepted, None)
    }

    pub(crate) fn download_with_consent(
        &self,
        component_id: &str,
        hf_consent_accepted: bool,
        once_offline_model: Option<&str>,
    ) -> DownloadComponentResult {
        let Some(transfer) = self
            .model_jobs
            .local(runtime_discovery::normalize_component_id(component_id))
        else {
            return DownloadComponentResult {
                started: false,
                status: "busy".into(),
                message: "This item is already being downloaded.".into(),
            };
        };
        self.start_tracked_download(
            component_id,
            hf_consent_accepted,
            once_offline_model,
            transfer,
        )
    }

    pub fn cancel_component_download(&self, component_id: &str) -> bool {
        self.component_store
            .cancel_runtime_download(runtime_discovery::normalize_component_id(component_id))
    }

    pub fn remove_component(&self, component_id: &str) -> RemoveComponentResult {
        if let Err(err) = self.require_local_models() {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: err.to_string(),
            };
        }
        let Some(_claim) = self
            .model_jobs
            .local(runtime_discovery::normalize_component_id(component_id))
        else {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: "Wait for this download to finish before removing it.".into(),
            };
        };
        if self
            .speech_router
            .local_backend()
            .runtime_info()
            .model_key
            .as_deref()
            == Some(runtime_discovery::normalize_component_id(component_id))
        {
            return RemoveComponentResult {
                removed: false,
                restart_required: false,
                message: "Select a different local model before removing the loaded model.".into(),
            };
        }
        runtime_discovery::remove_component_by_id(component_id, &self.paths, &self.component_store)
    }

    pub fn adopt_existing_models(&self, source_dir: &str) -> AdoptModelsResult {
        if let Err(err) = self.require_local_models() {
            return AdoptModelsResult {
                adopted_runtimes: 0,
                adopted_models: 0,
                warnings: vec![err.to_string()],
            };
        }
        let Some(_claim) = self.model_jobs.local("adopt-existing-models") else {
            return AdoptModelsResult {
                adopted_runtimes: 0,
                adopted_models: 0,
                warnings: vec!["OpenWhisper is quitting or already importing models.".into()],
            };
        };
        let result = runtime_discovery::adopt_existing_from_dir(
            source_dir,
            &self.paths,
            &self.component_store,
            &self.root_platform_cancel,
        );
        self.reload_runtime();
        result
    }

    /// Inspect crash logs for a previous-session GPU speech runtime crash and emit `"gpu:crash_offer"`
    /// if eligible (`a03-cpu-runtime-offer-after-crash`).
    pub fn check_gpu_crash_offer(&self) -> Option<GpuCrashOffer> {
        let settings = self.core_settings_snapshot();
        let offer = runtime_discovery::detect_gpu_crash_offer(&self.paths, &settings)?;
        self.event_emitter.emit(
            "gpu:crash_offer",
            json!({
                "crashModule": offer.crash_module,
                "crashTime": offer.crash_time,
                "message": offer.message,
            }),
        );
        *self
            .pending_gpu_crash_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(offer.clone());
        Some(offer)
    }

    /// Dismiss (or accept) the GPU crash offer, persisting `<crash_log>.offered` so it never re-appears
    /// for the same crash (`a03-cpu-runtime-offer-after-crash`).
    pub fn dismiss_gpu_crash_offer(
        &self,
        switch_to_cpu: bool,
    ) -> ControllerResult<DismissGpuCrashOfferResult> {
        let pending = self
            .pending_gpu_crash_offer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(offer) = pending {
            if let Err(err) = runtime_discovery::mark_gpu_crash_offered(&offer) {
                warn!("Failed to persist GPU crash .offered marker: {err}");
            }
        } else {
            // Even if check_gpu_crash_offer wasn't cached yet, mark any active crash log offered.
            let settings = self.core_settings_snapshot();
            if let Some(offer) = runtime_discovery::detect_gpu_crash_offer(&self.paths, &settings) {
                let _ = runtime_discovery::mark_gpu_crash_offered(&offer);
            }
        }

        if switch_to_cpu {
            let _ = self.update_settings(UiAppSettingsPatch {
                compute_device: Some("cpu".to_owned()),
                ..UiAppSettingsPatch::default()
            })?;
            Ok(DismissGpuCrashOfferResult {
                switched: true,
                runtime: "cpu".to_owned(),
            })
        } else {
            let current = self.get_settings().compute_device;
            Ok(DismissGpuCrashOfferResult {
                switched: false,
                runtime: current,
            })
        }
    }
}
