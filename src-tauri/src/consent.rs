//! Ephemeral per-request desktop consent gate (`DesktopConsentGate`).
//!
//! Enforces:
//! - `a04-meeting-insights-per-meeting` & `a24-insights-on-after-approval`: every meeting or
//!   external action prompts the desktop UI freshly via `consent:request` and NEVER persists
//!   approvals across meetings or sessions.
//! - `a30-dashboard-fresh-approval`: dashboard requests require fresh desktop confirmation.
//! - Bounded timeout + immediate cancellation on `shutdown()`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ow_automation::actions::consent::{
    ActionConsentGate, ActionDisclosure, ConsentDecision as ActionConsentDecision,
};
use ow_automation::actions::routing::RoutePlan;
use ow_meeting::consent::{
    ConsentDecision, InsightsConsentRequest, MeetingConsentGate, SpeakerPassConsentRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::controller::EventEmitter;

/// Default wall-clock timeout waiting for the user to respond to a desktop consent prompt.
pub const DEFAULT_CONSENT_TIMEOUT: Duration = Duration::from_secs(120);

/// Payload emitted to the UI on `"consent:request"` (matches `ConsentRequestEvent` in `ui/src/lib/ipc.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentRequestPayload {
    pub request_id: String,
    pub kind: String,
    pub title: String,
    pub destination: String,
    pub detail: String,
    pub allow_label: String,
    pub deny_label: String,
}

/// Strictly ephemeral desktop consent gate backed by `EventEmitter` + in-memory `oneshot` channels.
///
/// Approvals are NEVER cached or persisted across meetings or requests.
pub struct DesktopConsentGate {
    emitter: Arc<dyn EventEmitter>,
    routing_settings: OnceLock<Weak<RwLock<ow_core::AppSettings>>>,
    timeout: Duration,
    pending: Mutex<HashMap<String, oneshot::Sender<PromptReply>>>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PromptReply {
    Decision(bool),
    RetryAudio,
}

// A pending dialog belongs to the future that requested it. Ending a meeting
// can drop the future while the user is still looking at the approval.
struct PendingPrompt<'a> {
    gate: &'a DesktopConsentGate,
    id: &'a str,
}

impl Drop for PendingPrompt<'_> {
    fn drop(&mut self) {
        let abandoned = self
            .gate
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(self.id);
        // Shutdown drains the sender map before the task may be polled again.
        // Close from the guard so even a racing request is closed after emission.
        if abandoned.is_some() || *self.gate.shutdown_rx.borrow() {
            self.gate
                .emitter
                .emit("consent:closed", json!({"requestId": self.id}));
        }
    }
}

impl DesktopConsentGate {
    /// Construct a new [`DesktopConsentGate`] with the default 120 s timeout.
    #[must_use]
    pub fn new(emitter: Arc<dyn EventEmitter>) -> Self {
        Self::with_timeout(emitter, DEFAULT_CONSENT_TIMEOUT)
    }

    /// Construct a [`DesktopConsentGate`] with a custom timeout (useful for deterministic tests).
    #[must_use]
    pub fn with_timeout(emitter: Arc<dyn EventEmitter>, timeout: Duration) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Self {
            emitter,
            routing_settings: OnceLock::new(),
            timeout,
            pending: Mutex::new(HashMap::new()),
            shutdown_tx,
            shutdown_rx,
        }
    }

    pub(crate) fn use_routing_settings(&self, settings: &Arc<RwLock<ow_core::AppSettings>>) {
        let _ = self.routing_settings.set(Arc::downgrade(settings));
    }

    /// Resolve a pending consent prompt by `request_id`.
    ///
    /// Returns `true` if a waiting request was found and resolved, `false` if unknown/expired.
    pub fn respond(&self, request_id: &str, approved: bool) -> bool {
        self.send(request_id, PromptReply::Decision(approved))
    }

    pub(crate) fn retry_audio(&self, request_id: &str) -> bool {
        request_id.starts_with("meeting-audio-") && self.send(request_id, PromptReply::RetryAudio)
    }

    fn send(&self, request_id: &str, reply: PromptReply) -> bool {
        let sender = {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(request_id)
        };
        match sender {
            Some(tx) => tx.send(reply).is_ok(),
            None => false,
        }
    }

    /// Cancel all in-flight consent prompts immediately (called during `shutdown()`).
    pub fn cancel_all(&self) {
        let _ = self.shutdown_tx.send(true);
        let drained: Vec<_> = {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(PromptReply::Decision(false));
        }
    }

    /// Number of currently awaiting consent prompts.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Emit a fresh `"consent:request"` event and await an explicit user decision, timeout, or shutdown.
    pub async fn prompt(&self, payload: ConsentRequestPayload) -> Result<bool, String> {
        Ok(self.prompt_inner(payload, None).await? == PromptReply::Decision(true))
    }

    pub(crate) async fn prompt_audio(
        &self,
        issue: ow_audio::system_audio::AudioIssue,
    ) -> Result<PromptReply, String> {
        self.prompt_inner(
            ConsentRequestPayload {
                request_id: format!("meeting-audio-{}", Uuid::new_v4()),
                kind: "meeting_system_audio".into(),
                title: issue.title.into(),
                detail: issue.detail.into(),
                destination: issue.platform.into(),
                allow_label: "Continue microphone only".into(),
                deny_label: "Go back".into(),
            },
            Some(issue),
        )
        .await
    }

    async fn prompt_inner(
        &self,
        mut payload: ConsentRequestPayload,
        audio: Option<ow_audio::system_audio::AudioIssue>,
    ) -> Result<PromptReply, String> {
        if *self.shutdown_rx.borrow() {
            return Err("OpenWhisper is shutting down.".to_owned());
        }

        if payload.request_id.trim().is_empty() {
            payload.request_id = format!("consent-{}", Uuid::new_v4());
        }
        let request_id = payload.request_id.clone();

        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.insert(request_id.clone(), tx);
        }

        let _pending = PendingPrompt {
            gate: self,
            id: &request_id,
        };
        let mut wire = json!({
            "requestId": payload.request_id,
            "kind": payload.kind,
            "title": payload.title,
            "destination": payload.destination,
            "detail": payload.detail,
            "allowLabel": payload.allow_label,
            "denyLabel": payload.deny_label,
        });
        if let Some(issue) = audio {
            wire["systemAudio"] = json!(issue);
        }
        self.emitter.emit("consent:request", wire);

        let mut shutdown_rx = self.shutdown_rx.clone();
        tokio::select! {
            res = rx => match res {
                Ok(_) if *self.shutdown_rx.borrow() => Err("OpenWhisper is shutting down.".to_owned()),
                Ok(approved) => Ok(approved),
                Err(_) => Err("Consent request canceled.".to_owned()),
            },
            _ = tokio::time::sleep(self.timeout) => {
                Err("Consent request timed out.".to_owned())
            }
            _ = async {
                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => {
                Err("OpenWhisper is shutting down.".to_owned())
            }
        }
    }
}

#[async_trait]
impl MeetingConsentGate for DesktopConsentGate {
    async fn request_insights_consent(&self, request: &InsightsConsentRequest) -> ConsentDecision {
        let origin_note = if request.from_dashboard {
            "Requested from the browser Meeting Dashboard."
        } else {
            "Requested for this meeting only — approval is never saved for future meetings."
        };
        let takeover = request.purpose == ow_meeting::consent::ConsentPurpose::BackupAgentFailover;
        let label = |d: &ow_meeting::consent::ConsentDestination| {
            if d.model.is_empty() || d.display_name.contains(&d.model) {
                d.display_name.clone()
            } else {
                format!("{} ({})", d.display_name, d.model)
            }
        };
        let name = label(&request.destination);
        let backup_note = request
            .destination
            .backup
            .as_deref()
            .map(|b| {
                format!(
                    " If notes stop, you will be asked separately before {} takes over.",
                    label(b)
                )
            })
            .unwrap_or_default();

        let payload = ConsentRequestPayload {
            request_id: format!("consent-{}", Uuid::new_v4()),
            kind: if takeover {
                "meeting_backup"
            } else {
                "meeting_insights"
            }
            .into(),
            title: if takeover {
                format!("Use a backup agent for \"{}\"?", request.meeting_title)
            } else {
                format!("Allow AI insights for \"{}\"?", request.meeting_title)
            },
            detail: if takeover {
                format!(
                    "The original note taker stopped. Allow {name} to receive meeting text and write notes and the final report for this meeting? Recording continues either way."
                )
            } else {
                format!(
                    "Send transcript text from \"{}\" to {} ({}). {origin_note}{backup_note}",
                    request.meeting_title,
                    name,
                    if request.destination.is_remote {
                        "external model"
                    } else {
                        "local model"
                    }
                )
            },
            destination: name,
            allow_label: if takeover {
                "Use backup for this meeting"
            } else {
                "Allow for this meeting"
            }
            .into(),
            deny_label: if takeover {
                "Continue without AI notes"
            } else {
                "Keep transcript local"
            }
            .into(),
        };

        match self.prompt(payload).await {
            Ok(true) => ConsentDecision::Approved,
            Ok(false) => ConsentDecision::declined("AI insights declined by user."),
            Err(reason) => ConsentDecision::declined(reason),
        }
    }

    async fn request_openai_speaker_pass_consent(
        &self,
        request: &SpeakerPassConsentRequest,
    ) -> ConsentDecision {
        let payload = ConsentRequestPayload {
            request_id: format!("consent-{}", Uuid::new_v4()),
            kind: "openai_speaker_pass".to_owned(),
            title: format!("Identify speakers for \"{}\"?", request.meeting_title),
            destination: "OpenAI Speech API (system audio only)".to_owned(),
            detail: format!(
                "Upload ONLY the system-audio track ({} s) from \"{}\" to OpenAI for speaker labeling. \
                 Your microphone track, transcript, and participant names stay local.",
                request.system_audio_duration_s, request.meeting_title
            ),
            allow_label: "Upload system audio once".to_owned(),
            deny_label: "Cancel".to_owned(),
        };

        match self.prompt(payload).await {
            Ok(true) => ConsentDecision::Approved,
            Ok(false) => {
                ConsentDecision::declined("OpenAI speaker identification declined by user.")
            }
            Err(reason) => ConsentDecision::declined(reason),
        }
    }
}

impl DesktopConsentGate {
    /// Ask from synchronous code on any thread. The prompt runs on its own runtime because the
    /// caller may be inside a single-threaded one, which cannot block on itself.
    pub(crate) fn prompt_blocking(&self, payload: ConsentRequestPayload) -> Result<bool, String> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|err| err.to_string())?
                        .block_on(self.prompt(payload))
                })
                .join()
                .unwrap_or_else(|_| Err("The confirmation could not be shown.".to_owned()))
        })
    }
}

fn action_prompt(disclosure: &ActionDisclosure) -> ConsentRequestPayload {
    ConsentRequestPayload {
        request_id: format!("consent-{}", Uuid::new_v4()),
        kind: "action_delivery".to_owned(),
        title: format!("Run action \"{}\"?", disclosure.action_name),
        destination: disclosure.destination.clone(),
        detail: disclosure.material.clone(),
        allow_label: "Run action".to_owned(),
        deny_label: "Cancel".to_owned(),
    }
}

fn action_decision(decision: Result<bool, String>) -> ActionConsentDecision {
    match decision {
        Ok(true) => ActionConsentDecision::Approved,
        Ok(false) => ActionConsentDecision::Declined("Action declined by user.".to_owned()),
        Err(reason) => ActionConsentDecision::Declined(reason),
    }
}

impl ActionConsentGate for DesktopConsentGate {
    /// Ordinary speech can only enter the local name matcher after opting
    /// in here. Each match still requires confirm_route_judgment below.
    fn allow_auto_routing(&self) -> bool {
        self.routing_settings
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|settings| {
                settings.read().is_ok_and(|s| {
                    s.automation.voice_routing_enabled
                        && s.automation.voice_routing_confirm_on_dictation
                        && s.meetings.typesafe_enabled
                })
            })
    }

    /// Programs reach actions only with the Run actions permission, checked before this.
    fn allow_program_initiated(&self) -> bool {
        true
    }

    fn confirm_action(&self, disclosure: &ActionDisclosure) -> ActionConsentDecision {
        if disclosure.kind == ow_automation::actions::catalog::ActionKind::CopyOnly {
            return ActionConsentDecision::Approved;
        }
        action_decision(self.prompt_blocking(action_prompt(disclosure)))
    }

    fn confirm_action_async<'a>(
        &'a self,
        disclosure: &'a ActionDisclosure,
    ) -> ow_automation::hooks::webhooks::BoxFuture<'a, ActionConsentDecision> {
        Box::pin(async move {
            if disclosure.kind == ow_automation::actions::catalog::ActionKind::CopyOnly {
                return ActionConsentDecision::Approved;
            }
            action_decision(self.prompt(action_prompt(disclosure)).await)
        })
    }

    fn confirm_route_judgment(&self, destination: &str, plan: &RoutePlan) -> ActionConsentDecision {
        let payload = ConsentRequestPayload {
            request_id: format!("consent-{}", Uuid::new_v4()),
            kind: "action_route".to_owned(),
            title: "Route dictation with AI?".to_owned(),
            destination: destination.to_owned(),
            detail: serde_json::to_string_pretty(&serde_json::json!({
                "state": plan.state, "questions": plan.questions
            }))
            .unwrap_or_else(|_| plan.text.clone()),
            allow_label: "Allow once".to_owned(),
            deny_label: "Cancel".to_owned(),
        };
        let decision = self.prompt_blocking(payload);
        match decision {
            Ok(true) => ActionConsentDecision::Approved,
            Ok(false) => ActionConsentDecision::Declined("Routing declined by user.".to_owned()),
            Err(reason) => ActionConsentDecision::Declined(reason),
        }
    }
}
