//! What a meeting runs on: speech recognition, the note taker and echo removal.

use ow_remote::backend::MeetingConnection;
use std::sync::{Arc, Mutex, RwLock};

use ow_ai::agents::{CliAgentRunner, InstalledAgentRunner};
use ow_ai::llm::client::TextLlmClient;
use ow_ai::llm::profiles::{self as llm_profiles, TextLlmProfile};
use ow_core::catalog;
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::settings::MeetingAsrSource;
use ow_core::{AppEvent, AppSettings};
use ow_engine::backend::{
    BackendCapabilities, ModelLoadConfig, ProgressCallback, ReadyState, RuntimeInfo, SpeechBackend,
    TranscribeOptions,
};
use ow_engine::{EngineError, Transcript};
use ow_meeting::MeetingError;
use ow_meeting::agent::loop_runner::{
    InstalledAgentCore, MeetingAgentCore, NativeAgentConfig, NativeAgentCore, PassBudgets,
};
use ow_meeting::agent::remote::RemoteNotesCore;
use ow_meeting::consent::ConsentDestination;
use ow_meeting::echo::EchoCanceller;
use ow_meeting::engine::AgentCoreFactory;
use ow_platform::credentials::CredentialStore;
use ow_remote::ai_client::RemoteAi;
use serde_json::Value;
use tracing::warn;

use crate::adapters::default_agent_discovery;
use crate::controller::{
    AppController, ControllerError, ControllerResult, resolve_provider_api_key_from_store,
};
use crate::runtime_discovery::auto_discover_and_load_runtime;
use crate::speech_router::SwitchableSpeechBackend;

/// Echo removal shared with dictation.
pub struct MeetingEcho;

impl EchoCanceller for MeetingEcho {
    fn cancel(&self, mic: &[f32], speakers: &[f32]) -> Option<Vec<f32>> {
        let clean =
            ow_audio::echo::remove_echo(&ow_audio::dsp::pcm_f32_to_i16(mic), speakers.to_vec())?;
        Some(ow_audio::dsp::pcm_i16_to_f32(&clean))
    }
}

/// The recognizer meetings use: this computer's, or a paired one the user chose for meetings.
/// Where dictation runs makes no difference.
pub struct MeetingSpeech {
    router: Arc<SwitchableSpeechBackend>,
    remote: RwLock<Option<Arc<MeetingConnection>>>,
}

impl MeetingSpeech {
    pub(crate) fn new(router: Arc<SwitchableSpeechBackend>) -> Self {
        Self {
            router,
            remote: RwLock::new(None),
        }
    }

    pub(crate) fn revoke_host(&self) {
        if let Some(link) = self
            .remote
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            link.revoke();
        }
    }

    fn active(&self) -> Arc<dyn SpeechBackend> {
        if let Some(link) = self
            .remote
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            link.clone()
        } else {
            self.router.local_backend()
        }
    }
}

impl SpeechBackend for MeetingSpeech {
    fn load_model(&self, config: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        self.active().load_model(config)
    }

    fn transcribe(
        &self,
        pcm_16k: &[f32],
        options: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        self.active().transcribe(pcm_16k, options, progress)
    }

    fn preview(
        &self,
        samples: &[f32],
        options: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        // The session grant covers live transcription. Speculative windows
        // stay on this computer and must never change the selected route.
        if self.remote.read().map_or(true, |r| r.is_some()) {
            return Err(EngineError::Canceled);
        }
        self.router
            .local_backend()
            .preview(samples, options, progress)
    }

    fn unload(&self) -> Result<(), EngineError> {
        self.active().unload()
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.active().capabilities()
    }

    fn runtime_info(&self) -> RuntimeInfo {
        self.active().runtime_info()
    }
}

/// Meeting speech, and whether a meeting swapped the loaded model for its own.
pub(crate) struct MeetingSpeechState {
    pub speech: Arc<MeetingSpeech>,
    pub swapped: Mutex<bool>,
    pub starting: tokio::sync::Mutex<()>,
}

pub(crate) use ow_meeting::consent::notes_destination;

/// Whether the user's own assistant takes the notes over MCP.
pub(crate) fn notes_are_external(settings: &AppSettings) -> bool {
    matches!(
        settings.meetings.meeting_agent_core.as_str(),
        "none" | "external_mcp"
    )
}

pub(crate) type SharedAgentRunner = Arc<RwLock<Option<Arc<dyn InstalledAgentRunner>>>>;

/// Builds the note taker a destination names, with the settings and keys of that moment.
pub(crate) fn note_taker_factory(
    llm: Arc<dyn TextLlmClient>,
    credentials: Arc<dyn CredentialStore>,
    settings: Arc<RwLock<AppSettings>>,
    runner: SharedAgentRunner,
    remote: Arc<RemoteAi>,
) -> AgentCoreFactory {
    Arc::new(move |dest: &ConsentDestination| {
        if dest.kind == "external_mcp" {
            return Err(MeetingError::Agent(
                "Request this step from your connected assistant.".into(),
            ));
        }
        if dest.kind == REMOTE_HOST {
            let link = Arc::new(crate::remote_ai::NotesLink::new(&remote, dest)?);
            return Ok(Arc::new(RemoteNotesCore::new(link)) as Arc<dyn MeetingAgentCore>);
        }
        let live = settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if dest.kind == "installed_agent" {
            let runner = runner
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .unwrap_or_else(|| {
                    Arc::new(CliAgentRunner::new(Arc::new(default_agent_discovery())))
                });
            return Ok(Arc::new(InstalledAgentCore::for_meeting(
                &dest.provider_id,
                &dest.model,
                live.meetings.meeting_live_thinking,
                live.meetings.meeting_final_thinking,
                runner,
            )) as Arc<dyn MeetingAgentCore>);
        }
        let (profile, api_key) = notes_model(dest, &live, credentials.as_ref())?;
        Ok(Arc::new(NativeAgentCore::new(
            Arc::clone(&llm),
            NativeAgentConfig {
                profile,
                model: dest.model.clone(),
                api_key,
                reasoning_level: None,
                budgets: PassBudgets::default(),
            },
        )) as Arc<dyn MeetingAgentCore>)
    })
}

/// The model a destination names, and its key.
pub(crate) fn notes_model(
    dest: &ConsentDestination,
    settings: &AppSettings,
    credentials: &dyn CredentialStore,
) -> Result<(TextLlmProfile, String), MeetingError> {
    let all = serde_json::to_value(settings).unwrap_or(Value::Null);
    let provider = dest.provider_id.trim();
    let profile = llm_profiles::get_profile(Some(provider), &all)
        .ok_or_else(|| MeetingError::Agent(format!("Unknown meeting LLM provider: {provider}")))?;
    if !dest.is_remote && !profile.is_local() {
        return Err(MeetingError::Agent(
            "The meeting endpoint changed. Approve the new destination before continuing.".into(),
        ));
    }
    let api_key = if profile.requires_api_key() {
        resolve_provider_api_key_from_store(credentials, &profile.id, Some(&profile.api_key_env))
            .ok_or_else(|| {
                MeetingError::Agent(format!(
                    "No {} API key found; meeting agent offline",
                    profile.name
                ))
            })?
    } else {
        llm_profiles::AUTH_FREE_API_KEY.to_owned()
    };
    Ok((profile, api_key))
}

impl AppController {
    /// Get the speech recognizer ready for a meeting, loading the meeting's own model when the
    /// user chose one.
    pub(crate) async fn prepare_meeting_speech(&self, system_audio: bool) -> ControllerResult<()> {
        let settings = self.core_settings_snapshot();
        let state = &self.meeting_speech;
        let chosen = catalog::resolve_meeting_speech(&settings);
        if settings.meetings.meeting_speech_separate
            && settings.meetings.meeting_asr_source == MeetingAsrSource::Remote
        {
            let changed = || {
                ControllerError::InvalidInput(
                    "Select the paired computer again in Remote engine before starting a meeting."
                        .into(),
                )
            };
            let (pairing, token) = self
                .load_active_remote_pairing_and_token()
                .ok_or_else(changed)?;
            if chosen.remote_host_fingerprint.as_deref() != Some(&pairing.fingerprint) {
                return Err(changed());
            }
            let name = pairing.host_name.clone();
            let device = pairing.device_id.clone();
            let options = self.remote_options.clone();
            let connect = tokio::task::spawn_blocking(move || {
                MeetingConnection::open_with_options(pairing, token, options)
            })
            .await
            .map_err(|err| ControllerError::Busy(err.to_string()))?
            .map_err(|err| ControllerError::Busy(err.to_string()))?;
            let model = connect.runtime_info().model_label.unwrap_or_default();
            let audio = if system_audio {
                "microphone and system audio"
            } else {
                "microphone audio"
            };
            let approved = self.desktop_consent_gate().prompt(crate::consent::ConsentRequestPayload {
                request_id: String::new(),
                kind: "remote_meeting_audio".into(),
                title: format!("Send live meeting audio to {name}?"),
                destination: format!("{name} · {model}"),
                detail: format!("OpenWhisper will send {audio} to {name} for transcription during this meeting. Saved recordings stay here."),
                allow_label: "Allow for this meeting".into(),
                deny_label: "Cancel".into(),
            }).await.map_err(ControllerError::Busy)?;
            if !approved {
                return Err(ControllerError::InvalidInput(
                    "Meeting canceled. No audio was sent.".into(),
                ));
            }
            if self.capture_active()
                || self.is_shutting_down()
                || self.backup_gate.is_backup_active()
            {
                return Err(ControllerError::Busy(
                    "Cannot start the meeting while another operation is in progress.".into(),
                ));
            }
            let link = tokio::task::spawn_blocking(move || connect.ensure_ready().map(|_| connect))
                .await
                .map_err(|err| ControllerError::Busy(err.to_string()))?
                .map_err(|err| ControllerError::Busy(err.to_string()))?;
            let current = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !current.meeting_on_host()
                || current.paired_fingerprint() != chosen.remote_host_fingerprint.as_deref()
                || current
                    .remote
                    .remote_engine_client
                    .as_ref()
                    .and_then(|p| p.get("device_id"))
                    .and_then(Value::as_str)
                    != Some(&device)
            {
                return Err(changed());
            }
            *state
                .speech
                .remote
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(link));
            return Ok(());
        }
        let loaded = state.speech.runtime_info();
        let explicit_model = settings.meetings.meeting_speech_separate
            && !settings.meetings.meeting_asr_model.trim().is_empty();
        if (explicit_model || loaded.state != ReadyState::Ready)
            && (loaded.state != ReadyState::Ready
                || loaded.model_key.as_deref() != Some(&chosen.model_key))
            && let Some(model) = catalog::find_speech_model(&chosen.model_key)
        {
            let mut own = settings;
            own.speech.selected_model = model.backend.to_owned();
            own.speech
                .local_asr_models
                .insert(model.backend.to_owned(), model.key.to_owned());
            let _reload = self.servers.engine_updates.begin_reload();
            auto_discover_and_load_runtime(
                &self.paths,
                &self.component_store,
                &own,
                &self.speech_router.local_backend(),
            )
            .map_err(ControllerError::Busy)?;
            *state
                .swapped
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            if state.speech.runtime_info().model_key.as_deref() != Some(model.key) {
                self.release_meeting_speech();
                return Err(ControllerError::Busy(format!(
                    "Download {} before using it for meetings.",
                    model.label
                )));
            }
        }
        if state.speech.runtime_info().state != ReadyState::Ready {
            return Err(ControllerError::Busy(
                "Install a local speech model and runtime before starting a meeting.".into(),
            ));
        }
        Ok(())
    }

    /// Give dictation its own model back.
    pub(crate) fn release_meeting_speech(&self) {
        let state = &self.meeting_speech;
        state
            .speech
            .remote
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let swapped = std::mem::take(
            &mut *state
                .swapped
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if swapped {
            self.reload_runtime();
        }
    }

    /// Ask whoever takes the notes to change them. With the user's own assistant this waits for
    /// it to answer, so callers put a limit on it.
    pub async fn request_meeting_note(&self, text: &str) -> ControllerResult<()> {
        let Some(external) = self.meeting_engine.external_notes() else {
            self.meeting_engine.request_note_adjustment(text).await?;
            return Ok(());
        };
        let (request_id, done) = external.ask(text)?;
        self.publish_event(
            AppEvent::MeetingNoteAdjustmentRequested {
                meeting_id: self.meeting_engine.active_meeting_id().unwrap_or_default(),
                request_id: request_id.clone(),
                text: text.trim().to_owned(),
            },
            None,
        );
        match done.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(reason)) => Err(ControllerError::InvalidInput(reason)),
            Err(_) => {
                warn!("Meeting note request {request_id} was dropped");
                Err(ControllerError::Busy("The meeting ended first.".to_owned()))
            }
        }
    }
}
