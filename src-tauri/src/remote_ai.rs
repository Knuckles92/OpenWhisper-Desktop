//! Sends this computer's AI work to the paired host when the user chose it for a job.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use ow_ai::error::{AiError, AiResult, CancelToken};
use ow_ai::judge::{FastJudge, validate_answers};
use ow_ai::llm::client::TextLlmClient;
use ow_ai::llm::errors::KeyCheckResult;
use ow_ai::llm::profiles::TextLlmProfile;
use ow_ai::llm::protocol::{GenerateRequest, StreamEvent, StreamOptions, TextResult};
use ow_automation::actions::runtime::{AgentDispatcher, PairedAgent};
use ow_automation::actions::{Action, ActionOutcome, ActionOutput};
use ow_automation::hooks::webhooks::BoxFuture;
use ow_core::AppSettings;
use ow_core::host_jobs::{HostJob, MeetingServices, REMOTE_HOST, RouteChange};
use ow_core::identity::AppIdentity;
use ow_core::settings::MeetingSpeakerIdBackend;
use ow_meeting::agent::charter::ActivityTick;
use ow_meeting::agent::remote::RemoteNotes;
use ow_meeting::consent::ConsentDestination;
use ow_meeting::diarize::SpeakerEmbedder;
use ow_meeting::error::{MeetingError, MeetingResult};
use ow_platform::credentials::CredentialStore;
use ow_remote::RemoteError;
use ow_remote::ai_client::{PairingSource, RemoteAi};
use ow_remote::ai_host::ActivitySink;
use ow_remote::pairing::load_client_pairing;
use serde::Serialize;
use serde_json::{Value, json};

use crate::controller::{AppController, ControllerError, ControllerResult};

/// Older Rust profiles used one unscoped slot and marked the connection
/// with via_tailscale. Only those profiles should read that legacy slot.
pub(crate) fn saved_pairing(
    client: Option<&BTreeMap<String, Value>>,
    credentials: &dyn CredentialStore,
    key: &str,
) -> Option<(ow_remote::ClientPairing, String)> {
    let client = client?;
    let pairing = load_client_pairing(&json!({"remote_engine_client":client}))?;
    let service = AppIdentity::openwhisper().credential_service;
    let read = |name: &str| {
        credentials
            .get(service, name)
            .ok()
            .flatten()
            .filter(|v| !v.trim().is_empty())
    };
    let token = if client.contains_key("via_tailscale") {
        read("remote_engine_token").or_else(|| read(key))
    } else {
        read(key).or_else(|| {
            (key != ow_remote::TOKEN_CREDENTIAL)
                .then(|| read(ow_remote::TOKEN_CREDENTIAL))
                .flatten()
        })
    }?;
    Some((pairing, token))
}

/// Reads the saved pairing each time, so a new or forgotten host counts at once.
pub(crate) fn pairing_source(
    settings: Arc<RwLock<AppSettings>>,
    credentials: Arc<dyn CredentialStore>,
    key: String,
) -> PairingSource {
    Arc::new(move || {
        let client = settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remote
            .remote_engine_client
            .clone();
        saved_pairing(client.as_ref(), credentials.as_ref(), &key)
    })
}

/// Scope the host's text service to cleanup and its transforms. Shared clients
/// for judgments and meeting models must not inherit this pairing.
pub(crate) fn cleanup_llm(
    own: Arc<dyn TextLlmClient>,
    profile: &TextLlmProfile,
    settings: &AppSettings,
    remote: &RemoteAi,
) -> Option<Arc<dyn TextLlmClient>> {
    if !is_remote(profile) {
        return Some(own);
    }
    Some(Arc::new(RoutedLlm {
        own,
        remote: remote_for_settings(settings, remote)?,
    }))
}

struct RoutedLlm {
    own: Arc<dyn TextLlmClient>,
    remote: RemoteAi,
}

fn is_remote(profile: &TextLlmProfile) -> bool {
    profile.kind == REMOTE_HOST
}

impl RoutedLlm {
    async fn ask_host(&self, request: GenerateRequest) -> AiResult<TextResult> {
        if request.tools.is_some_and(|t| !t.is_empty()) {
            return Err(AiError::Generation(
                "A paired computer cannot run tools for this.".to_owned(),
            ));
        }
        let said = |role: &str| {
            request
                .messages
                .iter()
                .filter(|m| m["role"] == role)
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let budget = ["timeout", "timeout_s"]
            .iter()
            .find_map(|key| request.options[*key].as_f64())
            .unwrap_or(60.0);
        let (words, prompt) = (said("user"), said("system"));
        let answer = tokio::select! {
            answer = self.remote.text(
                &words,
                &prompt,
                request.reasoning_level.as_deref(),
                Duration::from_secs_f64(budget.clamp(1.0, 300.0)),
            ) => answer.map_err(ai_error)?,
            () = request.cancel.cancelled() => return Err(AiError::Canceled),
        };
        let text = answer["text"].as_str().unwrap_or_default().to_owned();
        Ok(TextResult {
            assistant_message: json!({ "role": "assistant", "content": text }),
            text,
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: "stop".to_owned(),
        })
    }
}

/// A paired host that is only busy or out of reach is worth asking again.
fn ai_error(err: RemoteError) -> AiError {
    let transient = matches!(
        err,
        RemoteError::Busy { .. } | RemoteError::ConnectionLost { .. }
    ) || matches!(&err, RemoteError::Request { code, .. } if code.as_deref() == Some("busy"));
    AiError::Stream {
        message: err.to_string(),
        status: None,
        transient,
        retry_after_s: None,
        output_seen: false,
        provider_message: String::new(),
    }
}

#[async_trait]
impl TextLlmClient for RoutedLlm {
    async fn complete(
        &self,
        profile: &TextLlmProfile,
        api_key: &str,
        request: GenerateRequest,
    ) -> AiResult<TextResult> {
        if is_remote(profile) {
            return self.ask_host(request).await;
        }
        self.own.complete(profile, api_key, request).await
    }

    async fn stream_with_tools(
        &self,
        profile: &TextLlmProfile,
        api_key: &str,
        request: GenerateRequest,
        options: StreamOptions,
        on_delta: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> AiResult<TextResult> {
        if is_remote(profile) {
            return self.ask_host(request).await;
        }
        self.own
            .stream_with_tools(profile, api_key, request, options, on_delta)
            .await
    }

    async fn list_models(
        &self,
        profile: &TextLlmProfile,
        api_key: &str,
        sort: Option<&str>,
        cancel: &CancelToken,
    ) -> AiResult<Vec<String>> {
        if is_remote(profile) {
            // The host's owner chooses its model.
            return Ok(Vec::new());
        }
        self.own.list_models(profile, api_key, sort, cancel).await
    }

    async fn verify_key(
        &self,
        profile: &TextLlmProfile,
        api_key: &str,
        cancel: &CancelToken,
    ) -> KeyCheckResult {
        self.own.verify_key(profile, api_key, cancel).await
    }

    async fn identify_local_server(&self, base_url: &str, cancel: &CancelToken) -> Option<String> {
        self.own.identify_local_server(base_url, cancel).await
    }

    async fn discover_local_models(
        &self,
        profile: &TextLlmProfile,
        api_key: Option<&str>,
        cancel: &CancelToken,
    ) -> AiResult<Vec<String>> {
        if is_remote(profile) {
            return Ok(Vec::new());
        }
        self.own
            .discover_local_models(profile, api_key, cancel)
            .await
    }
}

/// The paired host's judge, when Fast judgments are on and set to it.
pub(crate) fn judge_for(settings: &AppSettings, remote: &RemoteAi) -> Option<Arc<dyn FastJudge>> {
    if !HostJob::FastJudgments.on_host(settings) {
        return None;
    }
    Some(Arc::new(HostJudge(remote_for_settings(settings, remote)?)))
}

// Bind to the destination in the settings used to present the request for
// approval, even if a pairing changes before the user answers.
fn remote_for_settings(settings: &AppSettings, remote: &RemoteAi) -> Option<RemoteAi> {
    let pairing = load_client_pairing(&json!({
        "remote_engine_client": settings.remote.remote_engine_client
    }))?;
    Some(remote.for_pairing(pairing))
}

struct HostJudge(RemoteAi);

#[async_trait]
impl FastJudge for HostJudge {
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value> {
        let budget = Duration::from_secs_f64(timeout_s.unwrap_or(30.0).clamp(0.5, 60.0));
        let reply = tokio::select! {
            reply = self.0.judge(state, questions, budget) => reply,
            () = cancel.cancelled() => return None,
        };
        // Judgments decide things, so check what another computer sent like any model's answer.
        match reply {
            Ok(reply) => validate_answers(&json!({ "answers": reply["answers"] }), questions).ok(),
            Err(err) => {
                tracing::warn!("The paired computer made no judgment: {err}");
                None
            }
        }
    }

    fn model(&self) -> String {
        REMOTE_HOST.to_owned()
    }

    fn is_local(&self) -> bool {
        false
    }
}

/// Sends quick answers to the paired host's coding agent, and the rest to this computer's.
pub(crate) struct RoutedAgents {
    pub own: Arc<dyn AgentDispatcher>,
    pub remote: Arc<RemoteAi>,
}

impl AgentDispatcher for RoutedAgents {
    fn paired_agent(&self) -> Result<PairedAgent, String> {
        let approved = self
            .remote
            .current_pairing()
            .map_err(|err| err.to_string())?;
        let label = if approved.host_name.trim().is_empty() {
            &approved.host
        } else {
            &approved.host_name
        };
        Ok(PairedAgent {
            computer: label.split_whitespace().collect::<Vec<_>>().join(" "),
            dispatcher: Arc::new(HostAction(self.remote.for_pairing(approved))),
        })
    }

    fn dispatch<'a>(
        &'a self,
        action: &'a Action,
        prompt: &'a str,
        selection: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        if action.param_str("agent") == REMOTE_HOST {
            return Box::pin(async { stopped_ask("Approve the paired computer first.".into()) });
        }
        self.own.dispatch(action, prompt, selection)
    }
}

struct HostAction(RemoteAi);

fn stopped_ask(message: String) -> ActionOutcome {
    ActionOutcome {
        ok: false,
        message,
        output: None,
        output_target: ActionOutput::None,
        copied_fallback: false,
        stopped: true,
    }
}

impl AgentDispatcher for HostAction {
    fn dispatch<'a>(
        &'a self,
        action: &'a Action,
        prompt: &'a str,
        selection: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        Box::pin(async move {
            if action.param_str("agent") != REMOTE_HOST || action.param_str("mode") != "ask" {
                return stopped_ask("Paired host actions only support Quick answer mode.".into());
            }
            if let Err(err) = self.0.current_pairing() {
                return stopped_ask(err.to_string());
            }
            let words = crate::adapters::prompt_with_selection(prompt, selection);
            let result = self
                .0
                .ask(
                    "",
                    &words,
                    &action.param_str("model"),
                    Duration::from_secs(120),
                )
                .await;
            host_action_reply(action, result)
        })
    }
}

fn host_action_reply(action: &Action, result: Result<Value, RemoteError>) -> ActionOutcome {
    let reply = match result {
        Ok(reply) => reply,
        Err(RemoteError::Request {
            code: Some(code),
            message,
            ..
        }) if code == "canceled" => {
            return stopped_ask(message);
        }
        Err(err) => json!({ "message": err.to_string() }),
    };
    let text = |key: &str| reply[key].as_str().unwrap_or_default().to_owned();
    if reply["stopped"] == true {
        return stopped_ask(text("message"));
    }
    let ok = reply["ok"] == true;
    ActionOutcome {
        ok,
        message: match text("message") {
            said if !said.is_empty() || ok => said,
            _ => "The paired computer didn't answer.".to_owned(),
        },
        output: Some(text("output")).filter(|o| ok && !o.trim().is_empty()),
        output_target: if ok {
            action.output_target()
        } else {
            ActionOutput::None
        },
        copied_fallback: false,
        stopped: false,
    }
}

/// Meeting notes taken on the paired host.
pub(crate) struct NotesLink(RemoteAi);

impl NotesLink {
    pub(crate) fn new(remote: &RemoteAi, dest: &ConsentDestination) -> MeetingResult<Self> {
        let approved = load_client_pairing(&json!({"remote_engine_client": dest.paired_host}))
            .ok_or_else(|| {
                MeetingError::Agent(
                    "Pair with a computer before approving remote meeting notes.".into(),
                )
            })?;
        Ok(Self(remote.for_pairing(approved)))
    }
}

#[async_trait]
impl ow_meeting::intel::reports::PairedReportWriter for NotesLink {
    async fn generate(&self, request: Value) -> MeetingResult<String> {
        let reply = self
            .0
            .meeting(
                "meeting_custom_report",
                request,
                Duration::from_secs(600),
                None,
            )
            .await
            .map_err(|err| MeetingError::Agent(err.to_string()))?;
        Ok(reply["markdown"].as_str().unwrap_or_default().to_owned())
    }
}

#[async_trait]
impl RemoteNotes for NotesLink {
    async fn check(&self) -> Result<(), String> {
        let offers = self.0.capabilities().await.map_err(|e| e.to_string())?;
        if offers["meeting_ai"] == true {
            return Ok(());
        }
        Err(format!(
            "Meeting AI is off on {}. Turn it on in Settings → Remote engine there.",
            self.0.host_name()
        ))
    }

    async fn run(
        &self,
        request: Value,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> Result<Value, String> {
        let show = on_activity.map(|show| {
            Arc::new(move |tick: Value| {
                let text = |key: &str| tick[key].as_str().map(str::to_owned);
                show(ActivityTick {
                    kind: text("kind").unwrap_or_default(),
                    label: text("label").unwrap_or_default(),
                    tool_name: text("tool").filter(|t| !t.is_empty()),
                });
            }) as ActivitySink
        });
        self.0
            .meeting(
                "meeting_agent_turn",
                request,
                Duration::from_secs(900),
                show,
            )
            .await
            .map_err(|e| e.to_string())
    }
}

/// Tells voices apart here or on the paired host, as the user chose.
pub(crate) struct RoutedEmbedder {
    pub own: Option<Arc<dyn SpeakerEmbedder>>,
    pub remote: Arc<RemoteAi>,
    pub settings: Arc<RwLock<AppSettings>>,
}

impl RoutedEmbedder {
    fn on_host(&self) -> bool {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .meetings
            .meeting_speaker_id_backend
            == MeetingSpeakerIdBackend::RemoteHost
    }
}

impl SpeakerEmbedder for RoutedEmbedder {
    fn embed(&self, pcm_16k: &[f32]) -> MeetingResult<Option<Vec<f32>>> {
        if self.on_host() {
            return self
                .remote
                .speaker_embedding(pcm_16k)
                .map_err(|e| MeetingError::Agent(e.to_string()));
        }
        match &self.own {
            Some(own) => own.embed(pcm_16k),
            None => Ok(None),
        }
    }

    fn is_available(&self) -> bool {
        if self.on_host() {
            return self.remote.paired();
        }
        self.own.as_ref().is_some_and(|own| own.is_available())
    }
}

/// One job the paired host could do. Mirrors `RemoteJob` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteJobInfo {
    pub id: HostJob,
    pub on_host: bool,
    pub runs_here: bool,
    /// Sharing and provider readiness are separate in Python's greeting.
    pub offered: bool,
    pub available: Option<bool>,
    /// What answers there, such as "Ollama · small".
    pub with: String,
}

/// Mirrors `RemoteJobs` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteJobsInfo {
    /// Why the host could not say what it does, if it couldn't.
    pub problem: Option<String>,
    pub jobs: Vec<RemoteJobInfo>,
    pub fingerprint: String,
    pub local_name: String,
    pub engine: String,
    pub engine_available: Option<bool>,
    pub engine_status: String,
    pub device: String,
    pub compute_type: String,
    pub agent_ask: bool,
    pub agent_ask_available: Option<bool>,
    pub meeting_offered: MeetingServices,
    pub meeting_routed: MeetingServices,
    pub meeting_on_host: bool,
    pub client_only: bool,
    pub offers_checked: bool,
    pub local_meeting_model: String,
}

impl AppController {
    /// Which AI jobs run on the paired host, and which it offers.
    pub async fn get_remote_jobs(&self) -> RemoteJobsInfo {
        let before = self
            .core_settings_snapshot()
            .paired_fingerprint()
            .map(str::to_owned);
        let (mut ready, mut problem) = match self.remote_ai.ready().await {
            Ok(ready) => (ready, None),
            Err(err) => (Value::Null, Some(err.to_string())),
        };
        let settings = self.core_settings_snapshot();
        if settings.paired_fingerprint() != before.as_deref() {
            ready = Value::Null;
            problem = Some("The paired computer changed. Check the connection again.".into());
        }
        self.remote_jobs_info(&settings, &ready, problem)
    }

    /// A route edit returns the committed preferences even when the host is offline.
    /// An empty greeting leaves the client's previous service list intact.
    fn remote_jobs_info(
        &self,
        settings: &AppSettings,
        ready: &Value,
        problem: Option<String>,
    ) -> RemoteJobsInfo {
        let judgment_route = ow_ai::judge::route_from_settings(
            &serde_json::to_value(settings).unwrap_or(Value::Null),
        );
        let jobs = HostJob::ALL
            .into_iter()
            .map(|id| RemoteJobInfo {
                id,
                on_host: id.on_host(settings),
                runs_here: id.runs_here(settings)
                    && (id != HostJob::FastJudgments || !judgment_route.uses_paired_host()),
                offered: id.offered(&ready["capabilities"]),
                available: ready["ai"][id.key()]["available"].as_bool(),
                with: ready["ai"][id.key()]["label"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            })
            .collect();
        let engine = &ready["engine"];
        let report = ow_remote::models::Engine::from_report(engine, &ready["runtime"]);
        RemoteJobsInfo {
            problem,
            jobs,
            fingerprint: settings.paired_fingerprint().unwrap_or_default().to_owned(),
            local_name: ow_remote::wire::local_hostname(),
            engine: report.label,
            engine_available: engine["available"].as_bool(),
            engine_status: engine["status"].as_str().unwrap_or_default().into(),
            device: report.device,
            compute_type: report.compute_type,
            agent_ask: ready["capabilities"]["agent_ask"] == true,
            agent_ask_available: ready["ai"]["agent_ask"]["available"].as_bool(),
            meeting_offered: MeetingServices::offered(&ready["capabilities"]),
            meeting_routed: MeetingServices::routed(settings),
            offers_checked: !ready.is_null(),
            local_meeting_model: ow_core::catalog::resolve_meeting_speech(settings).model_key,
            meeting_on_host: settings.meeting_on_host(),
            client_only: std::env::var("OPENWHISPER_EDITION")
                .is_ok_and(|e| e.eq_ignore_ascii_case("client")),
        }
    }

    pub async fn move_remote_routes(
        self: &Arc<Self>,
        change: RouteChange,
    ) -> ControllerResult<RemoteJobsInfo> {
        let ready = if change.to_host && !change.ai.is_empty() {
            self.remote_ai
                .ready()
                .await
                .map_err(|err| ControllerError::Busy(err.to_string()))?
        } else {
            Value::Null
        };
        let ctrl = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            ctrl.update_settings_and_routes(
                Default::default(),
                Some((&change, &ready["capabilities"])),
            )?;
            let settings = ctrl.core_settings_snapshot();
            if settings.paired_fingerprint() != Some(&change.fingerprint) {
                return Err(ControllerError::Busy("The paired computer changed.".into()));
            }
            Ok(ctrl.remote_jobs_info(&settings, &ready, None))
        })
        .await
        .map_err(|err| ControllerError::Busy(err.to_string()))?
    }

    /// Send a job to the paired host, or bring it back to what did it here before.
    pub async fn move_remote_job(
        self: &Arc<Self>,
        job: HostJob,
        to_host: bool,
        fingerprint: String,
    ) -> ControllerResult<RemoteJobsInfo> {
        self.move_remote_routes(RouteChange {
            fingerprint,
            to_host,
            dictation: false,
            meetings: false,
            ai: vec![job],
            meeting_services: None,
        })
        .await
    }
}

/// How `controller` reaches its paired host.
#[must_use]
pub fn pairing_of(controller: &AppController) -> PairingSource {
    pairing_source(
        Arc::clone(&controller.settings),
        Arc::clone(&controller.credential_store),
        ow_remote::pairing::profile_credential(controller.paths()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_platform::credentials::MemoryCredentialStore;

    #[tokio::test]
    async fn cleanup_and_explicit_judgments_stay_bound_to_the_original_pairing() {
        let raw = json!({
            "remote_engine_client": {
                "host":"127.0.0.1", "port":1, "host_name":"Studio", "via":"code",
                "fingerprint":"AB".repeat(32), "device_id":"laptop", "paired_at":"first"
            },
            "transcript_cleanup_provider": "remote_host", "transcript_cleanup_enabled": true,
            "typesafe_provider": "remote_host", "typesafe_enabled": true
        });
        let mut settings: AppSettings = serde_json::from_value(raw.clone()).unwrap();
        let pairing = Arc::new(RwLock::new(load_client_pairing(&raw).unwrap()));
        let current = pairing.clone();
        let remote = Arc::new(RemoteAi::new(Arc::new(move || {
            Some((current.read().unwrap().clone(), "fake-token".into()))
        })));
        let own = Arc::new(ow_ai::llm::client::MockLlmClient::new());
        let profile = ow_ai::llm::profiles::builtin_profile(REMOTE_HOST).unwrap();
        let cleanup = cleanup_llm(own.clone(), &profile, &settings, &remote).unwrap();
        let judge = judge_for(&settings, &remote).unwrap();
        let route = ow_ai::judge::route_from_settings(&serde_json::to_value(&settings).unwrap());
        assert!(route.uses_paired_host());
        assert_eq!(route.name, "Studio");

        // Changing addresses is fine. A fresh pairing with the same certificate is not.
        pairing.write().unwrap().port = 2;
        let bound = remote_for_settings(&settings, &remote).unwrap();
        assert_eq!(bound.current_pairing().unwrap().port, 2);
        pairing.write().unwrap().paired_at = "later".into();
        assert!(bound.current_pairing().is_err());
        let reason = cleanup
            .complete(
                &profile,
                "",
                GenerateRequest::simple("", "clean", "private text"),
            )
            .await
            .unwrap_err();
        assert!(
            reason.to_string().contains("paired computer changed"),
            "{reason}"
        );
        assert!(
            judge
                .noul(
                    &json!("private words"),
                    "Is it?",
                    None,
                    None,
                    &CancelToken::new()
                )
                .await
                .is_none()
        );
        assert!(own.recorded_requests().is_empty());

        settings.remote.remote_engine_client = None;
        assert!(judge_for(&settings, &remote).is_none());
        assert!(cleanup_llm(own, &profile, &settings, &remote).is_none());
    }

    fn ask_action() -> Action {
        serde_json::from_value(json!({
            "id":"ask", "kind":"agent", "name":"Ask the host",
            "params":{"agent":"remote_host","mode":"ask","output":"clipboard"}
        }))
        .unwrap()
    }

    #[test]
    fn stopped_host_answers_discard_late_text_and_disable_fallback_copies() {
        for result in [
            Ok(json!({"ok":true, "stopped":true, "output":"late text"})),
            Err(ow_remote::ai_host::refused("canceled", "Canceled")),
        ] {
            let out = host_action_reply(&ask_action(), result);
            assert!(!out.ok && out.stopped);
            assert_eq!(out.output, None);
            assert_eq!(out.output_target, ActionOutput::None);
        }
    }

    #[tokio::test]
    async fn paired_actions_cancel_open_approvals_and_reject_replaced_pairings() {
        use crate::consent::DesktopConsentGate;
        use crate::controller::RecordingEventEmitter;
        use ow_automation::actions::{
            ActionExecutionContext, ActionRuntime, FakeAgentDispatcher, FakeClipboardSink,
            FakeLinkOpener, runtime::ActionRun,
        };
        use ow_automation::hooks::{
            EventBus, FakeProgramLauncher, InMemorySecretStore, MockHttpTransport,
        };

        let pairing = Arc::new(RwLock::new(
            load_client_pairing(&json!({"remote_engine_client":{
                "host":"127.0.0.1", "port":1, "host_name":"Studio", "via":"code",
                "fingerprint":"AB".repeat(32), "device_id":"laptop", "paired_at":"first"
            }}))
            .unwrap(),
        ));
        let current = pairing.clone();
        let local = Arc::new(FakeAgentDispatcher::new());
        let agents = Arc::new(RoutedAgents {
            own: local.clone(),
            remote: Arc::new(RemoteAi::new(Arc::new(move || {
                Some((current.read().unwrap().clone(), "fake-token".into()))
            }))),
        });
        let emitter = Arc::new(RecordingEventEmitter::new());
        let gate = Arc::new(DesktopConsentGate::new(emitter.clone()));
        let clipboard = Arc::new(FakeClipboardSink::new());
        let runtime = ActionRuntime::new(
            Arc::new(MockHttpTransport::new()),
            Arc::new(FakeProgramLauncher::new()),
            Arc::new(InMemorySecretStore::new()),
            Arc::new(FakeLinkOpener::new()),
            clipboard.clone(),
            agents,
            gate.clone(),
            EventBus::new(16, 0),
        );
        let ctx = ActionExecutionContext::user_dictated("paired", "private words");
        let settings = AppSettings::default();
        let ask = ask_action();
        for case in ["cancel", "replace", "shutdown"] {
            let run = ActionRun::default();
            let mut task = Box::pin(runtime.execute_controlled(&ask, &ctx, &settings, None, &run));
            tokio::select! {
                biased;
                _ = &mut task => panic!("must await approval"),
                () = std::future::ready(()) => {}
            }
            let events = emitter.events();
            let (kind, prompt) = events.last().unwrap();
            assert_eq!(kind, "consent:request");
            assert_eq!(prompt["destination"], "Paired host · Studio");
            assert_eq!(prompt["detail"], "private words");
            let id = prompt["requestId"].as_str().unwrap();
            if case == "replace" {
                pairing.write().unwrap().paired_at = "later".into();
                assert!(gate.respond(id, true));
                let out = task.await;
                assert!(out.stopped && out.message.contains("paired computer changed"));
            } else {
                if case == "shutdown" {
                    gate.cancel_all();
                } else {
                    assert!(run.cancel());
                }
                assert!(task.await.stopped);
                let events = emitter.events();
                let (kind, closed) = events.last().unwrap();
                assert_eq!(kind, "consent:closed");
                assert_eq!(closed["requestId"], id);
            }
            assert_eq!(gate.pending_count(), 0);
            assert!(!gate.respond(id, true));
            assert!(local.recorded_prompts().is_empty());
            assert!(clipboard.copied_texts().is_empty());
        }
    }

    #[tokio::test]
    async fn meeting_links_use_the_pairing_shown_at_approval_even_if_replaced_before_setup() {
        use ow_meeting::consent::{ConsentPurpose, MeetingConsentGrant, notes_destination};
        use ow_meeting::intel::reports::PairedReportWriter;

        let mut settings = AppSettings::default();
        settings.meetings.meeting_agent_core = REMOTE_HOST.into();
        settings.meetings.meeting_backup_agent = "codex".into();
        settings.remote.remote_engine_client = Some(
            serde_json::from_value(json!({
                "host": "127.0.0.1", "port": 1, "host_name": "Studio", "via": "code",
                "fingerprint": "AB".repeat(32), "device_id": "laptop", "paired_at": "first"
            }))
            .unwrap(),
        );
        let approved = notes_destination(&settings);
        let grant = MeetingConsentGrant {
            meeting_id: "meeting".into(),
            purpose: ConsentPurpose::StartLiveInsights,
            route_key: approved.route_key(),
        };
        let backup = approved.backup.as_deref().unwrap();
        assert!(backup.paired_host.is_none());
        assert!(!grant.authorizes("meeting", backup));
        let public = json!(approved);
        assert!(public.get("paired_host").is_none());
        let unbound = serde_json::from_value(public).unwrap();
        assert!(!grant.authorizes("meeting", &unbound));

        let client = settings.remote.remote_engine_client.as_mut().unwrap();
        client.insert("port".into(), json!(2));
        client.insert("host_name".into(), json!("Office"));
        assert!(grant.authorizes("meeting", &notes_destination(&settings)));
        // A new pairing with the very same certificate requires a fresh approval.
        let client = settings.remote.remote_engine_client.as_mut().unwrap();
        client.insert("paired_at".into(), json!("later"));
        let next = load_client_pairing(&json!({"remote_engine_client": client})).unwrap();
        assert!(!grant.authorizes("meeting", &notes_destination(&settings)));
        let remote = RemoteAi::new(Arc::new(move || Some((next.clone(), "new-key".into()))));
        assert!(NotesLink::new(&remote, &unbound).is_err());
        let link = NotesLink::new(&remote, &approved).unwrap();
        assert!(
            link.check()
                .await
                .unwrap_err()
                .contains("paired computer changed")
        );
        let err = link
            .run(json!({"new_segments": []}), None)
            .await
            .unwrap_err();
        assert!(err.contains("paired computer changed"));
        let err = link
            .generate(json!({"request": "Risks"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("paired computer changed"));
    }

    #[test]
    fn python_and_legacy_rust_pairings_use_their_own_saved_device_token() {
        let store = MemoryCredentialStore::new();
        let service = AppIdentity::openwhisper().credential_service;
        let key = "OPENWHISPER_REMOTE_ENGINE_TOKEN_123456789ABC";
        let mut client: BTreeMap<String, Value> = serde_json::from_value(json!({
            "host": "100.64.1.2", "port": 48690, "host_name": "Office",
            "fingerprint": "AB".repeat(32), "device_id":"my-device", "via":"approval",
            "alternates":["192.168.0.5"]
        }))
        .unwrap();
        store.set(service, "remote_engine_token", "legacy").unwrap();
        assert!(saved_pairing(Some(&client), &store, key).is_none());
        store
            .set(service, ow_remote::TOKEN_CREDENTIAL, "python")
            .unwrap();
        assert_eq!(
            saved_pairing(Some(&client), &store, key).unwrap().1,
            "python"
        );
        store.set(service, key, "scoped").unwrap();
        let (p, token) = saved_pairing(Some(&client), &store, key).unwrap();
        assert_eq!(p.address(), "100.64.1.2:48690");
        assert_eq!(p.alternates, ["192.168.0.5"]);
        assert_eq!(token, "scoped");
        assert_eq!(
            ow_remote::pairing::saved_address(&client).as_deref(),
            Some("100.64.1.2:48690")
        );
        client.insert("via_tailscale".into(), json!(true));
        assert_eq!(
            saved_pairing(Some(&client), &store, key).unwrap().1,
            "legacy"
        );
        assert!(saved_pairing(None, &store, key).is_none());
    }
}
