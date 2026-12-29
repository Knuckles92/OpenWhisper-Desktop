//! What a meeting runs on: speech recognition, the note taker and echo removal.

use ow_remote::backend::MeetingConnection;
use std::sync::{Arc, Mutex, RwLock};

use ow_ai::agents::{CliAgentRunner, InstalledAgentRunner};
use ow_ai::llm::client::TextLlmClient;
use ow_ai::llm::profiles::{self as llm_profiles, TextLlmProfile};
use ow_audio::meeting::SystemAudioPolicy;
use ow_core::AppSettings;
use ow_core::catalog;
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::settings::MeetingAsrSource;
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

use crate::adapters::default_agent_discovery;
use crate::controller::{AppController, ControllerError, ControllerResult};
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
    let current = llm_profiles::get_profile(Some(provider), &all);
    let (profile, current_matches) = if let Some(snapshot) = &dest.text_endpoint {
        let profile = snapshot.to_profile();
        if profile.id != provider || !ow_ai::llm::endpoints::editable(&profile) {
            return Err(MeetingError::Agent("Invalid meeting endpoint.".into()));
        }
        let current_matches = current.as_ref().is_some_and(|live| {
            ow_ai::llm::endpoints::credential_account(live)
                == ow_ai::llm::endpoints::credential_account(&profile)
        });
        (profile, current_matches)
    } else {
        let profile = current.ok_or_else(|| {
            MeetingError::Agent(format!("Unknown meeting LLM provider: {provider}"))
        })?;
        if ow_ai::llm::endpoints::editable(&profile) {
            return Err(MeetingError::Agent(
                "Approve the meeting endpoint before continuing.".into(),
            ));
        }
        (profile, true)
    };
    if !dest.is_remote && !profile.is_local() {
        return Err(MeetingError::Agent(
            "The meeting endpoint changed. Approve the new destination before continuing.".into(),
        ));
    }
    let api_key = if profile.requires_api_key() {
        let key = if current_matches {
            crate::text_endpoints::resolve_text_key(credentials, &profile)
        } else {
            crate::text_endpoints::stored_text_key(credentials, &profile)
        };
        key.ok_or_else(|| {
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

/// A retry always runs a new native probe. The microphone-only selection
/// lives just in this launch and never changes the next meeting's settings.
async fn resolve_system_audio(
    gate: &crate::consent::DesktopConsentGate,
    probe: impl Fn() -> Option<ow_audio::system_audio::AudioIssue> + Clone + Send + 'static,
) -> ControllerResult<bool> {
    loop {
        let task = tokio::task::spawn_blocking(probe.clone());
        let issue = match tokio::time::timeout(std::time::Duration::from_secs(8), task).await {
            Ok(Ok(None)) => return Ok(true),
            Ok(Ok(Some(issue))) => issue,
            _ => ow_audio::system_audio::timed_out(),
        };
        if !retry_system_audio(gate, issue).await? {
            return Ok(false);
        }
    }
}

async fn retry_system_audio(
    gate: &crate::consent::DesktopConsentGate,
    issue: ow_audio::system_audio::AudioIssue,
) -> ControllerResult<bool> {
    use crate::consent::PromptReply;
    match gate
        .prompt_audio(issue)
        .await
        .map_err(ControllerError::InvalidInput)?
    {
        PromptReply::RetryAudio => Ok(true),
        PromptReply::Decision(true) => Ok(false),
        PromptReply::Decision(false) => Err(ControllerError::InvalidInput(
            "Meeting start canceled.".into(),
        )),
    }
}

/// Each attempt returns through the normal teardown path before another
/// prompt, so no capture, host connection or speech lease is held while idle.
async fn start_with_audio_policy<T, F>(
    gate: &crate::consent::DesktopConsentGate,
    mut policy: SystemAudioPolicy,
    probe: impl Fn() -> Option<ow_audio::system_audio::AudioIssue> + Clone + Send + 'static,
    mut start: impl FnMut(SystemAudioPolicy) -> F,
) -> ControllerResult<T>
where
    F: std::future::Future<Output = ControllerResult<T>>,
{
    loop {
        if policy == SystemAudioPolicy::Required
            && !resolve_system_audio(gate, probe.clone()).await?
        {
            policy = SystemAudioPolicy::Disabled;
        }
        match start(policy).await {
            Err(ControllerError::Meeting(MeetingError::SystemAudioUnavailable))
                if policy == SystemAudioPolicy::Required =>
            {
                if !retry_system_audio(gate, ow_audio::system_audio::open_failed()).await? {
                    policy = SystemAudioPolicy::Disabled;
                }
            }
            result => return result,
        }
    }
}

impl AppController {
    /// Desktop launches have an Arc so the dashboard can call back through a
    /// weak reference. Opening an archive once does not opt in future meetings.
    pub async fn start_desktop_meeting(
        self: &Arc<Self>,
        title: String,
        with_insights: bool,
    ) -> ControllerResult<crate::controller::UiMeetingDetail> {
        self.start_desktop_meeting_capture(title, with_insights, true, None, false, false)
            .await
    }

    pub async fn start_desktop_meeting_capture(
        self: &Arc<Self>,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
        capture_only: bool,
        demo: bool,
    ) -> ControllerResult<crate::controller::UiMeetingDetail> {
        let title = if demo {
            if !self.core_settings_snapshot().general.developer_mode || capture_only {
                return Err(ControllerError::InvalidInput(
                    "Demo meetings require Developer mode and a transcript.".into(),
                ));
            }
            ow_meeting::engine::DEMO_TITLE.to_owned()
        } else {
            title
        };
        if with_insights
            && self
                .core_settings_snapshot()
                .meetings
                .builtin_note_taker()
                .is_none()
        {
            return Err(ControllerError::InvalidInput(
                "Choose a built-in note taker in Meeting Intelligence settings.".into(),
            ));
        }
        // Shortcuts, call detection and tray starts can arrive without a
        // visible studio. The preflight is limited to actual desktop audio.
        let mut policy = SystemAudioPolicy::optional(capture_system_audio && !demo);
        if self.meeting_cpal_port.is_some() {
            if crate::controller::meeting_mode_notice(&self.core_settings_snapshot()).is_some() {
                self.emit_ui_event("meeting:setup-request", serde_json::json!({}));
                return Err(ControllerError::InvalidInput(
                    "Review the Meeting Mode notice before starting.".into(),
                ));
            }
            if policy == SystemAudioPolicy::Optional
                && cfg!(any(target_os = "linux", target_os = "macos"))
            {
                policy = SystemAudioPolicy::Required;
            }
        }
        let meeting = start_with_audio_policy(
            self.desktop_consent_gate(),
            policy,
            ow_audio::system_audio::check,
            |audio| {
                let title = title.clone();
                async move {
                    let dashboard = self.get_server_statuses().meeting_dashboard;
                    if self.meeting_engine.active_meeting_id().is_none()
                        && dashboard.running
                        && !dashboard.auto_start
                    {
                        self.servers().stop_meeting_dashboard().await;
                    }
                    self.start_meeting_with_input(
                        title,
                        with_insights,
                        audio,
                        external_notes,
                        capture_only,
                        demo,
                    )
                    .await
                }
            },
        )
        .await?;
        if self
            .core_settings_snapshot()
            .meetings
            .meeting_web_ui_enabled
            && let Err(err) = self.servers().ensure_meeting_dashboard(self).await
        {
            self.emit_ui_event("toast", serde_json::json!({
                "message": format!("Meeting started, but browser sharing could not start. {err}"),
                "tone":"warning",
            }));
        }
        Ok(meeting)
    }

    /// Get the speech recognizer ready for a meeting, loading the meeting's own model when the
    /// user chose one.
    pub(crate) async fn prepare_meeting_speech(&self, system_audio: bool) -> ControllerResult<()> {
        let settings = self.core_settings_snapshot();
        if self.client_only() && !settings.meeting_on_host() {
            return Err(ControllerError::InvalidInput(
                "Choose a paired computer for meetings in Remote engine.".into(),
            ));
        }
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
        let active = (loaded.state == ReadyState::Ready)
            .then_some(loaded.model_key.as_deref().unwrap_or_default());
        if let catalog::MeetingSpeechPlan::Local { .. } =
            catalog::meeting_speech_plan(&settings, active)
                .map_err(ControllerError::InvalidInput)?
            && let Some(model) = ow_core::custom_speech::descriptor(&settings, &chosen.model_key)
        {
            let mut own = settings;
            own.speech.selected_model = model.backend.to_owned();
            own.speech
                .local_asr_models
                .insert(model.backend.to_owned(), chosen.model_key.clone());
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
            if state.speech.runtime_info().model_key.as_deref() != Some(chosen.model_key.as_str()) {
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
        let id = self.meeting_engine.active_meeting_id().unwrap_or_default();
        let result = self
            .meeting_engine
            .queue_note_adjustment(&id, text)?
            .finish()
            .await?;
        if result.ok {
            Ok(())
        } else {
            Err(ControllerError::InvalidInput(
                result
                    .error
                    .unwrap_or_else(|| "Note adjustment failed.".into()),
            ))
        }
    }
}

#[cfg(test)]
mod system_audio_tests {
    use super::*;
    use crate::consent::{ConsentRequestPayload, DesktopConsentGate};
    use crate::controller::RecordingEventEmitter;
    use ow_audio::system_audio::mac_issue;
    use std::sync::atomic::{AtomicBool, Ordering};

    async fn prompt_id(events: &RecordingEventEmitter) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some((_, event)) = events
                    .events()
                    .into_iter()
                    .find(|(name, _)| name == "consent:request")
                {
                    return event["requestId"].as_str().unwrap().to_owned();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn meeting_audio_dialog_retries_detection_and_forgets_the_previous_choice() {
        let events = Arc::new(RecordingEventEmitter::new());
        let gate = DesktopConsentGate::new(events.clone());
        let first = Arc::new(AtomicBool::new(true));
        let check = resolve_system_audio(&gate, move || {
            first.swap(false, Ordering::SeqCst).then(mac_issue)
        });
        let (system, ()) = tokio::join!(check, async {
            let id = prompt_id(&events).await;
            assert_eq!(events.events()[0].1["systemAudio"]["platform"], "macos");
            assert!(gate.retry_audio(&id));
            assert!(!gate.respond(&id, true));
        });
        assert!(system.unwrap());
        assert_eq!(gate.pending_count(), 0);
        for microphone_only in [true, false] {
            let events = Arc::new(RecordingEventEmitter::new());
            let gate = DesktopConsentGate::new(events.clone());
            let (choice, ()) =
                tokio::join!(resolve_system_audio(&gate, || Some(mac_issue())), async {
                    assert!(gate.respond(&prompt_id(&events).await, microphone_only));
                });
            if microphone_only {
                assert!(!choice.unwrap());
            } else {
                assert!(choice.is_err());
            }
            assert!(resolve_system_audio(&gate, || None).await.unwrap());
        }
    }

    #[tokio::test]
    async fn failed_real_open_after_preflight_can_retry_use_mic_or_cancel() {
        use crate::adapters::CpalMeetingAudioPort;
        use SystemAudioPolicy::{Disabled, Required};
        use ow_audio::{AudioBackend, DeviceKind, FakeAudioBackend};
        use ow_meeting::capture::MeetingAudioPort;
        use std::sync::atomic::AtomicUsize;

        for answer in ["retry", "mic", "cancel"] {
            let events = Arc::new(RecordingEventEmitter::new());
            let gate = DesktopConsentGate::new(events.clone());
            let probes = Arc::new(AtomicUsize::new(0));
            let offers = probes.clone();
            let (backend, injector) = FakeAudioBackend::manual(16000, 1);
            let mut speaker = backend.list_input_devices().unwrap().remove(0);
            speaker.kind = DeviceKind::Loopback;
            speaker.id = "monitor".into();
            backend.set_open_failure("monitor", "permission revoked");
            backend.set_loopback_devices(vec![speaker.clone()]);
            let port = CpalMeetingAudioPort::new(backend.clone());
            let start = start_with_audio_policy(
                &gate,
                Required,
                move || {
                    offers.fetch_add(1, Ordering::SeqCst);
                    None
                },
                |policy| {
                    port.set_system_audio_policy(policy);
                    std::future::ready(
                        port.start()
                            .map(|()| policy)
                            .map_err(ControllerError::Meeting),
                    )
                },
            );
            let (result, ()) = tokio::join!(start, async {
                let id = prompt_id(&events).await;
                assert_eq!(probes.load(Ordering::SeqCst), 1);
                assert!(!port.health().mic_active && !port.health().loopback_active);
                assert!(!injector.push_frames(vec![0.; 320]));
                assert!(
                    events.events()[0].1["systemAudio"]["detail"]
                        .as_str()
                        .unwrap()
                        .contains("microphone")
                );
                if answer == "retry" {
                    speaker.id = "replacement".into();
                    backend.set_loopback_devices(vec![speaker]);
                    assert!(gate.retry_audio(&id));
                } else {
                    assert!(gate.respond(&id, answer == "mic"));
                }
            });
            assert_eq!(gate.pending_count(), 0);
            assert_eq!(
                probes.load(Ordering::SeqCst),
                if answer == "retry" { 2 } else { 1 }
            );
            match answer {
                "retry" => assert_eq!(result.unwrap(), Required),
                "mic" => assert_eq!(result.unwrap(), Disabled),
                _ => assert!(result.unwrap_err().to_string().contains("canceled")),
            }
            assert_eq!(port.health().mic_active, answer != "cancel");
            assert_eq!(port.health().loopback_active, answer == "retry");
            port.stop().unwrap();
            assert!(!injector.push_frames(vec![0.; 320]));
        }
    }

    #[tokio::test]
    async fn optional_and_disabled_capture_do_not_probe_or_prompt() {
        use crate::adapters::CpalMeetingAudioPort;
        use ow_audio::FakeAudioBackend;
        use ow_meeting::capture::MeetingAudioPort;

        let events = Arc::new(RecordingEventEmitter::new());
        let gate = DesktopConsentGate::new(events.clone());
        let (backend, _) = FakeAudioBackend::manual(16000, 1);
        let port = CpalMeetingAudioPort::new(backend);
        for policy in [SystemAudioPolicy::Optional, SystemAudioPolicy::Disabled] {
            start_with_audio_policy(
                &gate,
                policy,
                || panic!("unexpected preflight"),
                |mode| {
                    port.set_system_audio_policy(mode);
                    std::future::ready(port.start().map_err(ControllerError::Meeting))
                },
            )
            .await
            .unwrap();
            assert!(port.health().mic_active);
            assert!(!port.health().loopback_active);
            assert!(events.events().is_empty());
            port.stop().unwrap();
        }
    }

    #[tokio::test]
    async fn audio_retry_cannot_resolve_an_unrelated_desktop_confirmation() {
        let events = Arc::new(RecordingEventEmitter::new());
        let gate = DesktopConsentGate::new(events.clone());
        let check = gate.prompt(ConsentRequestPayload {
            request_id: String::new(),
            kind: "quit_busy".into(),
            title: "Quit?".into(),
            destination: String::new(),
            detail: String::new(),
            allow_label: "Quit".into(),
            deny_label: "Stay".into(),
        });
        let (approved, ()) = tokio::join!(check, async {
            let id = prompt_id(&events).await;
            assert!(!gate.retry_audio(&id));
            assert_eq!(gate.pending_count(), 1);
            assert!(gate.respond(&id, false));
        });
        assert!(!approved.unwrap());
    }
}
