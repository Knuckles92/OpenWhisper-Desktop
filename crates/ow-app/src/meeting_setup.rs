//! Bind the first-meeting dialog to the same speech route, speaker files,
//! playback device and capture backend as the desktop.
use crate::{
    controller::AppController,
    runtime_discovery::{self, UiComponentInfo},
};
use ow_audio::meeting::setup::{AudioCheck, CheckResult};
use ow_core::{
    AppSettings,
    catalog::{self, MeetingSpeechPlan},
    settings::MeetingSpeakerIdBackend,
};
use ow_engine::backend::{ReadyState, SpeechBackend};
use ow_platform::speaker::SpeakerSetup;
use ow_remote::backend::MeetingConnection;
use serde::Serialize;
use serde_json::json;
use std::sync::{Arc, MutexGuard};

pub(crate) struct SetupSession {
    id: String,
    audio: Arc<AudioCheck>,
    models_ready: bool,
    closing: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SetupModels {
    pub speech: String,
    pub remote: bool,
    pub speech_error: Option<String>,
    pub missing: Vec<UiComponentInfo>,
    pub speakers: Option<SpeakerSetup>,
    pub remote_speakers: Option<bool>,
    pub ready: bool,
}

impl AppController {
    fn setup_slot(&self) -> MutexGuard<'_, Option<SetupSession>> {
        self.meetings
            .setup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn setup_open(&self) -> bool {
        self.setup_slot().is_some()
    }

    pub fn open_meeting_setup(&self) -> Result<String, String> {
        let _starting = self
            .meetings
            .speech
            .starting
            .try_lock()
            .map_err(|_| "A meeting is starting.")?;
        if self.capture_active() || self.is_shutting_down() || self.backup_gate.is_backup_active() {
            return Err("Finish recording or processing before opening Meeting Mode setup.".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut slot = self.setup_slot();
        if slot.is_some() {
            return Err("Meeting Mode setup is already open.".into());
        }
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|s| s.meeting_setup_open = true);
        *slot = Some(SetupSession {
            id: id.clone(),
            audio: Arc::new(AudioCheck::default()),
            models_ready: false,
            closing: false,
        });
        Ok(id)
    }

    fn setup_audio(&self, id: &str) -> Result<Arc<AudioCheck>, String> {
        self.setup_slot()
            .as_ref()
            .filter(|s| s.id == id && !s.closing)
            .map(|s| s.audio.clone())
            .ok_or_else(|| "Meeting Mode setup has closed.".into())
    }

    /// Called on a blocking worker so a quiet device cannot stall the window.
    pub fn check_meeting_audio(&self, id: &str, system: bool) -> Result<CheckResult, String> {
        let check = self.setup_audio(id)?;
        let _guard = self
            .backup_gate
            .try_acquire_activity(ow_db::backup::GateActivity::Dictation)
            .map_err(|e| e.to_string())?;
        self.stop_mic_test();
        self.audio_player.stop();
        check.run(
            self.audio_backend.as_ref(),
            self.playback_backend.as_ref(),
            self.input_priority(),
            system,
            ow_meeting::capture::mix_loopback_to_mono,
            |sample| {
                self.emit_ui_event("meeting:audio-check", json!({"id":id,"sample":sample}));
            },
        )
    }

    pub fn close_meeting_setup(&self, id: &str, complete: bool) -> Result<(), String> {
        let audio = {
            let mut slot = self.setup_slot();
            let Some(session) = slot.as_mut().filter(|s| s.id == id && !s.closing) else {
                return if complete {
                    Err("Meeting Mode setup has closed.".into())
                } else {
                    Ok(())
                };
            };
            if complete && !(session.models_ready && session.audio.verified()) {
                return Err("Check the meeting models and audio first.".into());
            }
            session.closing = true;
            session.audio.clone()
        };
        audio.close();
        let result = if complete {
            self.commit_core_settings(|s| {
                let mut next = s.clone();
                next.meetings.meeting_setup_complete = true;
                Ok(next)
            })
            .map_err(|e| e.to_string())
        } else {
            Ok(())
        };
        let mut slot = self.setup_slot();
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|s| s.meeting_setup_open = false);
        *slot = None;
        result
    }

    pub(crate) fn cancel_meeting_setup(&self) {
        let id = self.setup_slot().as_ref().map(|s| s.id.clone());
        if let Some(id) = id {
            let _ = self.close_meeting_setup(&id, false);
        }
    }

    pub async fn inspect_meeting_setup(
        self: &Arc<Self>,
        id: String,
    ) -> Result<SetupModels, String> {
        self.setup_audio(&id)?;
        let settings = self.core_settings_snapshot();
        let remote_speakers = if settings.effective_meeting_speaker_id_backend()
            == MeetingSpeakerIdBackend::RemoteHost
        {
            let jobs = self.get_remote_jobs().await;
            Some(jobs.problem.is_none() && jobs.meeting_offered.speakers)
        } else {
            None
        };
        let this = self.clone();
        let data =
            tokio::task::spawn_blocking(move || this.meeting_files(&settings, remote_speakers))
                .await
                .map_err(|e| e.to_string())?;
        let mut slot = self.setup_slot();
        let session = slot
            .as_mut()
            .filter(|s| s.id == id && !s.closing)
            .ok_or("Meeting Mode setup has closed.")?;
        session.models_ready = data.ready;
        Ok(data)
    }

    fn meeting_files(&self, s: &AppSettings, remote_speakers: Option<bool>) -> SetupModels {
        let speakers = (!self.client_only()
            && matches!(
                s.effective_meeting_speaker_id_backend(),
                MeetingSpeakerIdBackend::Local
            ))
        .then(|| self.speaker_setup());
        let loaded = self.speech_router.local_backend().runtime_info();
        let active = (loaded.state == ReadyState::Ready)
            .then_some(loaded.model_key.as_deref().unwrap_or_default());
        let mut result = SetupModels {
            speech: String::new(),
            remote: false,
            speech_error: None,
            missing: vec![],
            speakers,
            remote_speakers,
            ready: false,
        };
        if self.client_only() && !s.meeting_on_host() {
            result.remote = true;
            result.speech_error =
                Some("Choose a paired computer for meetings in Remote engine.".into());
            return result;
        }
        match catalog::meeting_speech_plan(s, active) {
            Err(error) => result.speech_error = Some(error),
            Ok(MeetingSpeechPlan::Loaded) => {
                result.speech = loaded
                    .model_label
                    .or(loaded.model_key)
                    .unwrap_or(loaded.backend_id)
            }
            Ok(MeetingSpeechPlan::Paired) => {
                result.remote = true;
                match self.check_paired_speech(s) {
                    Ok(name) => result.speech = name,
                    Err(e) => result.speech_error = Some(e),
                }
            }
            Ok(MeetingSpeechPlan::Local { model, runtime }) => {
                let components = self.list_components();
                let desc = ow_core::custom_speech::descriptor(s, &model).expect("catalog plan");
                let custom = ow_core::custom_speech::find(s, &model);
                result.speech = custom
                    .as_ref()
                    .map_or_else(|| desc.label.to_owned(), |m| m.label.clone());
                let device = catalog::selected_device_for_backend(s, desc.backend);
                let installed = if catalog::uses_transcribe_cpp(desc.backend) {
                    ow_engine::runtime::find_transcribe_library(
                        &self.paths.runtimes_dir.join(runtime),
                    )
                    .is_ok()
                } else {
                    runtime_discovery::discover_runtime_dir(
                        &self.paths,
                        s,
                        runtime_discovery::parse_device_preference(&device),
                    )
                    .is_some()
                };
                for id in [model.as_str(), runtime] {
                    if id == model
                        && let Some(m) = &custom
                    {
                        if !std::path::Path::new(&m.path).is_file() {
                            result.speech_error =
                                Some(format!("The file for {} is missing.", m.label));
                        }
                        continue;
                    }
                    if id == runtime && installed {
                        continue;
                    }
                    match components.iter().find(|p| p.id == id) {
                        Some(p) if p.restart_required => {
                            result.speech_error = Some(format!(
                                "Restart RustyWhisper to finish installing {}.",
                                p.name
                            ))
                        }
                        Some(p) if p.status == "installed" && id == model => {}
                        Some(p) if p.status != "unavailable" => result.missing.push(p.clone()),
                        _ => {
                            result.speech_error = Some(
                                "The selected speech runtime is unavailable on this computer."
                                    .into(),
                            )
                        }
                    }
                }
            }
        }
        result.ready = result.speech_error.is_none()
            && result.missing.is_empty()
            && remote_speakers != Some(false)
            && result
                .speakers
                .as_ref()
                .is_none_or(|p| p.blocked.is_none() && p.model_ready && p.runtime_ready);
        result
    }

    /// Settings uses the same short-lived, pinned speech check as Meeting Setup.
    /// No capture session, model change or audio consent is needed for a handshake.
    pub async fn test_meeting_connection(self: &Arc<Self>) -> Result<String, String> {
        let settings = self.core_settings_snapshot();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.check_paired_speech(&settings))
            .await
            .map_err(|e| e.to_string())?
    }

    fn check_paired_speech(&self, settings: &AppSettings) -> Result<String, String> {
        let changed =
            "Select the paired computer again in Remote engine before starting a meeting.";
        if !settings.meeting_on_host() {
            return Err(changed.into());
        }
        let (pairing, token) = self.load_active_remote_pairing_and_token().ok_or(changed)?;
        if pairing.fingerprint != settings.meetings.meeting_remote_fingerprint {
            return Err(changed.into());
        }
        let device = pairing.device_id.clone();
        let link =
            MeetingConnection::open_with_options(pairing, token, self.remote_options.clone())
                .map_err(|e| e.to_string())?;
        let info = link.runtime_info();
        let latest = self.core_settings_snapshot();
        if !latest.meeting_on_host()
            || latest.paired_fingerprint() != settings.paired_fingerprint()
            || latest
                .remote
                .remote_engine_client
                .as_ref()
                .and_then(|p| p.get("device_id"))
                .and_then(serde_json::Value::as_str)
                != Some(&device)
        {
            return Err(changed.into());
        }
        Ok(info.device_info)
    }
}
