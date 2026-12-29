//! Microphones, speech models and the active recognizer.

use super::*;

use ow_audio::dsp::analyze_loudness_f32;
use ow_audio::{DeviceKind, StreamConfig, TARGET_SAMPLE_RATE_HZ};
use ow_core::AppSettings;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

pub(super) fn map_core_backend_to_ui(selected_model: &str) -> &'static str {
    if let Some(model) = catalog::SPEECH_MODELS
        .iter()
        .find(|m| m.backend == selected_model)
    {
        return model.backend;
    }
    match selected_model {
        "remote" => "remote",
        "api" | "openai_api" => "openai_api",
        _ => "parakeet",
    }
}

pub(super) fn build_recorder_config(paths: &AppPaths, s: &AppSettings) -> RecorderConfig {
    let mut cfg = RecorderConfig::new(paths.recorded_audio_file());
    cfg.device_priority = input_preferences(s).capture_keys(&[]);
    let vad_enabled = s
        .extra
        .get("vad_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    cfg.vad = vad_enabled.then(ow_audio::VadConfig::default);
    let noise_suppression = s
        .extra
        .get("noise_suppression")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    cfg.echo_cancellation = s.audio.audio_echo_cancellation;
    cfg.remove_dc_offset = noise_suppression;
    cfg
}

impl AppController {
    /// Discover and load the configured local speech runtime + `.gguf` model on the local backend,
    /// recording any custom `runtime_dir` validation error (`a14-runtime-folder-checked`).
    pub fn reload_local_speech_runtime(&self) {
        if self.client_only() {
            return;
        }
        let _reload = self.servers.engine_updates.begin_reload();
        let settings = self.core_settings_snapshot();
        let local_backend = self.speech_router.local_backend();
        match runtime_discovery::auto_discover_and_load_runtime(
            &self.paths,
            &self.component_store,
            &settings,
            &local_backend,
        ) {
            Ok(()) => {
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            Err(err) => {
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(err);
            }
        }
    }

    /// Bridge transport changes to the desktop, independently of visible webviews.
    /// Keep only a weak reference while waiting, including during retry delays.
    pub fn start_remote_link_watch(self: &Arc<Self>) {
        use crate::speech_router::ActiveSpeechRoute;
        let weak = Arc::downgrade(self);
        // Audio changes multiple times per second. Avoid rebuilding the
        // model catalog, pairing details and settings for each speech packet.
        let mut audio = self.speech_router.remote_backend().audio_updates();
        let subscriber = weak.clone();
        tauri::async_runtime::spawn(async move {
            while audio.changed().await.is_ok() {
                let Some(ctrl) = subscriber.upgrade() else {
                    break;
                };
                if ctrl.is_shutting_down() {
                    break;
                }
                let activity = audio.borrow_and_update().activity();
                if ctrl.speech_router.active_route() == ActiveSpeechRoute::Remote {
                    ctrl.emit_ui_event("remote:activity", json!(activity));
                }
            }
        });
        let mut changes = self.speech_router.remote_backend().link_updates();
        tauri::async_runtime::spawn(async move {
            let mut revision = 0;
            loop {
                let Some(ctrl) = weak.upgrade() else {
                    break;
                };
                if ctrl.is_shutting_down() {
                    break;
                }
                let next = *changes.borrow_and_update();
                let selected = ctrl.speech_router.active_route() == ActiveSpeechRoute::Remote;
                if selected {
                    ctrl.emit_remote_status();
                    if revision != next {
                        ctrl.emit_ui_event("speech:status", json!(ctrl.get_runtime_status()));
                        ctrl.emit_ui_event(
                            "openwhisper://settings-updated",
                            json!(ctrl.get_settings()),
                        );
                    }
                }
                revision = next;
                let retry = selected
                    .then(|| ctrl.speech_router.remote_backend().retry_after())
                    .flatten();
                drop(ctrl);
                if let Some(delay) = retry {
                    tokio::select! {
                        result = changes.changed() => if result.is_err() { break; },
                        _ = tokio::time::sleep(delay) => {
                            let Some(ctrl) = weak.upgrade() else { break; };
                            let dispatched = ctrl.retry_remote_link(false);
                            drop(ctrl);
                            if !dispatched {
                                tokio::time::sleep(Duration::from_secs(1)).await;
                            }
                        }
                    }
                } else if changes.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    pub(super) fn retry_remote_link(&self, immediate: bool) -> bool {
        let Ok(_guard) = self.runtime_change.try_lock() else {
            return false;
        };
        if self.is_shutting_down()
            || self.speech_router.active_route() != crate::speech_router::ActiveSpeechRoute::Remote
        {
            return false;
        }
        // A live remote take can reclaim its host while recording. A final
        // decode coordinates its own bounded reconnect before submitting audio.
        if self.capture_active()
            && !self
                .dictation
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recording
                .as_ref()
                .is_some_and(|take| take.remote.is_some())
        {
            return false;
        }
        self.speech_router
            .remote_backend()
            .retry_connection(immediate);
        true
    }

    pub(super) fn sync_recorder_device_from_settings(&self, s: &AppSettings) {
        let mut recorder = self
            .dictation
            .recorder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if recorder.is_recording() {
            return;
        }
        let cfg = build_recorder_config(&self.paths, s);
        *recorder = AudioRecorder::new(Arc::clone(&self.audio_backend), cfg)
            .with_callbacks(self.dictation.recorder_callbacks.clone());
    }

    pub fn reload_runtime(&self) -> UiRuntimeStatus {
        self.reload_configured_runtime(true)
    }

    /// A verified worker completion can arrive after either package or after
    /// the user switches models. Serialize it with selection and capture.
    pub fn activate_installed_speech(&self, component_id: &str) {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settings = self.core_settings_snapshot();
        if self.client_only()
            || !catalog::serves_selected_speech(
                &settings,
                runtime_discovery::normalize_component_id(component_id),
            )
        {
            return;
        }
        let info = self.speech_router.local_backend().runtime_info();
        if info.state == ReadyState::Ready
            && info.model_key
                == catalog::selected_model_for_backend(&settings, &settings.speech.selected_model)
                    .ok()
        {
            return;
        }
        self.reload_runtime_locked(false);
    }

    pub(super) fn reload_configured_runtime(&self, refresh_pairing: bool) -> UiRuntimeStatus {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let status = self.reload_runtime_locked(refresh_pairing);
        if status.backend == "remote" {
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        status
    }

    pub(crate) fn capture_active(&self) -> bool {
        self.setup_open()
            || self.rule_dictation_busy()
            || self
                .upload_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|(job, _)| matches!(job.status.as_str(), "queued" | "transcribing"))
            || self.get_dictation_state() != DictationState::Idle
            || self.meetings.engine.is_active()
            || self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|w| w.recorder.is_some())
    }

    pub(super) fn reload_runtime_locked(&self, refresh_pairing: bool) -> UiRuntimeStatus {
        if !self.is_shutting_down()
            && !self.backup_gate.maintenance_active()
            && !self.capture_active()
        {
            let settings = self.core_settings_snapshot();
            if catalog::is_local_backend(&settings.speech.selected_model) {
                self.reload_local_speech_runtime();
            } else {
                if settings.speech.selected_model == "remote" {
                    if refresh_pairing {
                        self.refresh_speech_pairing();
                    }
                    if let Err(err) = self.speech_router.remote_backend().connect() {
                        warn!("Could not connect the paired speech engine: {err}");
                    }
                    self.emit_remote_status();
                }
                *self
                    .runtime_validation_error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
        let status = self.get_runtime_status();
        self.event_emitter.emit("speech:status", json!(status));
        status
    }

    pub fn list_audio_devices(&self) -> ControllerResult<Vec<UiAudioDevice>> {
        let devices = self.audio_backend.list_input_devices()?;
        let saved = input_preferences(&self.core_settings_snapshot());
        let mut seen = std::collections::HashSet::new();
        Ok(devices
            .iter()
            .filter(|d| !ow_audio::backend::is_system_alias(&d.name))
            .filter(|d| seen.insert(d.key()))
            .map(|d| UiAudioDevice {
                id: saved.device_token(d, &devices),
                name: d.name.clone(),
                host_api: d.host_api.clone(),
                is_default: d.is_default,
                is_connected: true,
                sample_rate_hz: d.default_sample_rate,
                channels: d.channels,
            })
            .collect())
    }

    pub fn register_custom_speech_model(
        &self,
        model: ow_core::custom_speech::CustomSpeechModel,
    ) -> ControllerResult<String> {
        self.require_local_models()?;
        let model =
            ow_engine::custom_speech::prepare(model).map_err(ControllerError::InvalidInput)?;
        let mut key = String::new();
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            key = ow_core::custom_speech::register(&mut next, model)
                .map_err(ControllerError::InvalidInput)?;
            Ok(next)
        })?;
        Ok(key)
    }

    pub fn forget_custom_speech_model(&self, key: &str) -> ControllerResult<()> {
        self.require_local_models()?;
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            ow_core::custom_speech::forget(&mut next, key)
                .map_err(ControllerError::InvalidInput)?;
            Ok(next)
        })
    }

    #[must_use]
    pub fn list_speech_models(&self) -> Vec<UiSpeechModelInfo> {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active_model =
            catalog::selected_model_for_backend(&settings, &settings.speech.selected_model)
                .unwrap_or_else(|_| "parakeet-v3".to_owned());

        let mut models: Vec<UiSpeechModelInfo> = catalog::SPEECH_MODELS
            .iter()
            .map(|m| {
                let model_dir = self.paths.models_dir.join(m.key);
                let storage_bytes = if self.client_only() {
                    None
                } else {
                    ow_engine::model_files::installed_bytes(&model_dir, m)
                };
                let size_mb = m.artifacts.iter().map(|a| a.size_bytes).sum::<u64>() / (1024 * 1024);
                UiSpeechModelInfo {
                    id: m.key.to_owned(),
                    name: m.label.to_owned(),
                    backend: m.backend.to_owned(),
                    family: m.family.to_owned(),
                    size_mb,
                    languages: m.languages_summary.to_owned(),
                    installed: storage_bytes.is_some(),
                    storage_bytes,
                    active: settings.speech.selected_model == m.backend && active_model == m.key,
                    description: m.purpose.to_owned(),
                    streaming_supported: m.preview,
                    meeting_supported: m.meeting_supported,
                    english_only: m.language_codes == ["en"],
                }
            })
            .collect();

        for model in ow_core::custom_speech::registered(&settings).filter(|_| !self.client_only()) {
            let Some(base) = model.base() else {
                continue;
            };
            let file = std::fs::metadata(&model.path)
                .ok()
                .filter(|meta| meta.is_file());
            models.push(UiSpeechModelInfo {
                active: settings.speech.selected_model == model.backend
                    && active_model == model.key,
                streaming_supported: model.supports_preview(),
                meeting_supported: model.supports_meetings(),
                family: base.family.to_owned(),
                size_mb: file.as_ref().map_or(0, |meta| meta.len() / (1024 * 1024)),
                storage_bytes: file.as_ref().map(std::fs::Metadata::len),
                installed: file.is_some(),
                languages: match model.multilingual {
                    Some(true) => "Multilingual",
                    Some(false) => "English",
                    None => "Languages depend on the model",
                }
                .into(),
                english_only: model.multilingual == Some(false),
                description: "A local file you added".into(),
                backend: model.backend,
                id: model.key,
                name: model.label,
            });
        }

        let (cloud, selected) = ow_core::speech_endpoints::current(
            &settings.speech,
            &chrono::Utc::now().date_naive().to_string(),
        );
        models.push(UiSpeechModelInfo {
            id: selected.clone(),
            name: format!("{} {selected}", cloud.name),
            backend: "openai_api".to_owned(),
            family: "Cloud Speech API".to_owned(),
            size_mb: 0,
            storage_bytes: None,
            languages: "90+ languages".to_owned(),
            installed: true,
            active: settings.speech.selected_model == "api"
                || settings.speech.selected_model == "openai_api",
            description: ow_core::speech_endpoints::audio_destination_sentence(&cloud),
            streaming_supported: false,
            meeting_supported: false,
            english_only: false,
        });

        models
    }

    #[must_use]
    pub fn get_runtime_status(&self) -> UiRuntimeStatus {
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let info = self.speech_scheduler.runtime_info();
        let backend = map_core_backend_to_ui(&settings.speech.selected_model).to_owned();
        let ready = matches!(info.state, ReadyState::Ready);
        let device_active = match info.active_device {
            Some(device) => device.label().to_owned(),
            None if backend == "remote" => String::new(),
            None => "cpu".to_owned(),
        };
        let loaded_model_id = info.model_key.clone();
        let loaded_model_name = info.model_label.clone().or_else(|| {
            loaded_model_id.as_deref().map(|key| {
                catalog::find_speech_model(key)
                    .map_or_else(|| key.to_owned(), |m| m.label.to_owned())
            })
        });
        let message = if !info.device_info.trim().is_empty() {
            info.device_info.clone()
        } else {
            match info.state {
                ReadyState::Ready => "Speech runtime loaded and ready.".to_owned(),
                ReadyState::Loading | ReadyState::Warming => "Loading speech runtime...".to_owned(),
                ReadyState::ModelMissing => "Selected speech model is not installed.".to_owned(),
                ReadyState::RuntimeMissing => "Speech runtime library is not installed.".to_owned(),
                ReadyState::NeedsKey => "Cloud speech API key required.".to_owned(),
                ReadyState::Offline => "Speech backend is offline.".to_owned(),
                ReadyState::Failed => "Speech runtime error.".to_owned(),
            }
        };

        // The selected file may have changed while the speech worker is
        // loading it. Honor an explicit preview opt-out on either file.
        let allows_preview = |key: &str| {
            ow_core::custom_speech::find(&settings, key).is_none_or(|m| m.supports_preview())
        };
        let local_preview = !catalog::is_local_backend(&settings.speech.selected_model)
            || (loaded_model_id.as_deref().is_none_or(allows_preview)
                && settings
                    .speech
                    .local_asr_models
                    .get(&settings.speech.selected_model)
                    .is_none_or(|key| allows_preview(key)));
        UiRuntimeStatus {
            recognition_hints: self.supports_recognition_hints(),
            live_preview_supported: self.speech_backend.capabilities().live_preview
                && local_preview,
            backend,
            runtime_name: if catalog::uses_transcribe_cpp(&settings.speech.selected_model) {
                "transcribe.cpp".into()
            } else {
                info.backend_id
            },
            device_active,
            loaded_model_id,
            loaded_model_name,
            ready,
            vram_mb: None,
            message,
        }
    }

    /// Start a live microphone level test emitting `"audio:level"` events from real input capture.
    pub fn start_mic_test(
        &self,
        device_id: Option<String>,
    ) -> ControllerResult<MicTestStartResult> {
        let _runtime = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        self.check_rule_idle()?;
        if self.setup_open() {
            return Err(ControllerError::Busy(
                "Close Meeting Mode setup first.".into(),
            ));
        }
        let _ = self.stop_mic_test();

        let devices = self.audio_backend.list_input_devices().unwrap_or_default();
        let chosen = device_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .and_then(|id| ow_audio::input_preferences::resolve_selection(id, &devices))
            .cloned()
            .or_else(|| {
                ow_audio::backend::ranked_candidates(
                    &self.input_priority_for(&devices),
                    &devices,
                    &[],
                )
                .into_iter()
                .next()
            })
            .or_else(|| devices.first().cloned());

        let cfg = StreamConfig {
            device_id: chosen.as_ref().map(|d| d.id.clone()).or(device_id),
            kind: DeviceKind::Input,
            preferred_sample_rate: Some(TARGET_SAMPLE_RATE_HZ),
            preferred_channels: Some(1),
        };

        let emitter = Arc::clone(&self.event_emitter);
        let last_emit = Arc::new(std::sync::Mutex::new(
            Instant::now() - Duration::from_secs(1),
        ));
        let err_emitter = Arc::clone(&self.event_emitter);

        let stream = self.audio_backend.open_capture(
            &cfg,
            Box::new(move |samples: &[f32]| {
                if samples.is_empty() {
                    return;
                }
                let should_emit = {
                    let mut last = last_emit
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if last.elapsed() >= Duration::from_millis(33) {
                        *last = Instant::now();
                        true
                    } else {
                        false
                    }
                };
                if !should_emit {
                    return;
                }
                let metrics = analyze_loudness_f32(samples);
                emitter.emit(
                    "audio:level",
                    json!({
                        "level": metrics.normalized_height,
                        "peak": metrics.peak,
                        "rms": metrics.rms,
                        "db": metrics.rms_dbfs,
                        "source": "mic_test",
                    }),
                );
            }),
            Box::new(move |err_msg: String| {
                err_emitter.emit(
                    "toast",
                    json!({ "message": format!("Mic test error: {err_msg}"), "tone": "warning" }),
                );
            }),
        )?;

        let device_name = chosen
            .map(|d| d.display_name())
            .unwrap_or_else(|| stream.format().device.display_name());
        let mut guard = self
            .mic_test_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut prev) = guard.replace(stream) {
            prev.stop();
        }
        Ok(MicTestStartResult {
            active: true,
            device_name,
        })
    }

    /// Stop any active microphone test capture stream.
    pub fn stop_mic_test(&self) -> MicTestStopResult {
        let mut guard = self
            .mic_test_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stopped = if let Some(mut s) = guard.take() {
            s.stop();
            true
        } else {
            false
        };
        MicTestStopResult { stopped }
    }

    pub(crate) fn sync_speech_route_from_settings(&self, s: &AppSettings) {
        let route =
            crate::speech_router::ActiveSpeechRoute::from_backend_setting(&s.speech.selected_model);
        self.speech_router.set_route(route);
        if route == crate::speech_router::ActiveSpeechRoute::Cloud {
            let (ep, model) = ow_core::speech_endpoints::current(
                &s.speech,
                &chrono::Utc::now().date_naive().to_string(),
            );
            if ep.id != s.speech.api_transcription_endpoint {
                self.speech_router.set_cloud_backend(None);
                tracing::warn!("The configured speech service is unavailable.");
            } else {
                let backend = crate::speech_router::SwitchableSpeechBackend::cloud_backend(
                    &ep,
                    model,
                    self.speech_credential(&ep),
                    s.speech.transcript_style != "verbatim",
                );
                self.speech_router.set_cloud_backend(Some(backend));
            }
        }
        self.servers
            .set_remote_host_keep_records(s.remote.remote_host_keep_records);
        self.servers
            .set_remote_host_model_management(s.remote.remote_host_model_management);
        self.servers
            .set_remote_host_tailscale_trust(s.remote.remote_host_tailscale_trust);
    }
}
