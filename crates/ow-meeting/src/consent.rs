//! Per-meeting privacy and consent gates for Meeting Mode.
//!
//! Enforces the critical privacy contracts from `docs/port/differences.md`:
//! - `a04-meeting-insights-per-meeting` & `a24-insights-on-after-approval`: AI insights consent
//!   is requested per meeting, names the exact destination (primary + optional backup), and is
//!   NEVER persisted across meetings.
//! - `a30-dashboard-fresh-approval`: Browser/dashboard requests that would send meeting text to
//!   a hosted model or installed agent require fresh desktop approval naming the meeting and
//!   destination.
//! - `a04-meeting-speaker-pass-desktop-only`, `a10-openai-speakers-read-local`,
//!   `a25-openai-speakers-desktop-only`: Saved `meeting_speaker_id_backend: openai` always reads
//!   as `Local`; the optional OpenAI speaker pass runs ONLY from an explicit per-meeting desktop
//!   confirmation and sends ONLY the system-audio track.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use ow_ai::llm::endpoints;
use ow_ai::llm::profiles::{self, TextLlmSnapshot};
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::{AppSettings, MeetingSpeakerIdBackend};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Exact destination named in a per-meeting AI insights or report consent prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentDestination {
    /// Route kind: `"builtin_llm"` or `"installed_agent"`.
    pub kind: String,
    /// Provider or agent identifier (e.g. `"openrouter"`, `"anthropic"`, `"claude_code"`).
    pub provider_id: String,
    /// Human-readable destination name shown in the confirmation prompt.
    pub display_name: String,
    /// Model identifier (`""` for agent default).
    pub model: String,
    /// Whether this destination leaves the local computer.
    pub is_remote: bool,
    /// Optional backup destination (authorized separately if invoked).
    #[serde(default)]
    pub backup: Option<Box<ConsentDestination>>,
    /// Saved client metadata at prompt creation. Never take an approval from IPC or storage.
    #[serde(skip)]
    pub paired_host: Option<BTreeMap<String, Value>>,
    /// Frozen editable connection. Never accept a destination supplied by the UI.
    #[serde(skip)]
    pub text_endpoint: Option<TextLlmSnapshot>,
}

impl ConsentDestination {
    /// Construct a built-in LLM destination descriptor.
    #[must_use]
    pub fn builtin_llm(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
        is_remote: bool,
    ) -> Self {
        Self {
            kind: "builtin_llm".to_owned(),
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            model: model.into(),
            is_remote,
            backup: None,
            paired_host: None,
            text_endpoint: None,
        }
    }

    /// Construct an installed coding-agent destination descriptor.
    #[must_use]
    pub fn installed_agent(
        agent_id: impl Into<String>,
        display_name: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            kind: "installed_agent".to_owned(),
            provider_id: agent_id.into(),
            display_name: display_name.into(),
            model: model.into(),
            is_remote: true,
            backup: None,
            paired_host: None,
            text_endpoint: None,
        }
    }

    /// Attach a backup destination name for display in the consent prompt.
    #[must_use]
    pub fn with_backup(mut self, backup: ConsentDestination) -> Self {
        self.backup = Some(Box::new(backup));
        self
    }

    /// Returns a compact, stable route fingerprint used to verify that an approved grant
    /// matches the exact destination being invoked.
    #[must_use]
    pub fn route_key(&self) -> String {
        if let Some(snapshot) = &self.text_endpoint {
            return serde_json::json!([
                self.kind,
                self.provider_id,
                self.model,
                self.is_remote,
                endpoints::credential_account(&snapshot.to_profile())
            ])
            .to_string();
        }
        if let Some(pair) = &self.paired_host {
            // ClientPairing::same_pairing ignores a rename or a move to a new address.
            return serde_json::json!([
                self.kind,
                self.provider_id,
                self.model,
                self.is_remote,
                pair.get("fingerprint"),
                pair.get("device_id"),
                pair.get("paired_at"),
                pair.get("via")
            ])
            .to_string();
        }
        format!(
            "{}:{}:{}:{}",
            self.kind, self.provider_id, self.model, self.is_remote
        )
    }

    /// Returns `true` when sending text to this destination requires fresh desktop approval
    /// (any remote hosted model or any installed agent).
    #[must_use]
    pub fn requires_external_approval(&self) -> bool {
        self.is_remote || self.kind == "installed_agent"
    }
}

/// Coding agents that can take meeting notes, with the names people know them by.
const NOTE_AGENTS: [(&str, &str); 3] = [
    ("claude_code", "Claude Code"),
    ("codex", "Codex"),
    ("opencode_cli", "OpenCode"),
];

/// Where the user's meeting notes come from, for the approval prompt.
pub fn notes_destination(settings: &AppSettings) -> ConsentDestination {
    let m = &settings.meetings;
    let primary = primary_notes_destination(settings);
    let backup = m.meeting_backup_agent.as_str();
    if m.builtin_note_taker().is_some_and(|core| backup != core)
        && let Some(agent) = installed_destination(settings, backup)
    {
        return primary.with_backup(agent);
    }
    primary
}

fn installed_destination(settings: &AppSettings, core: &str) -> Option<ConsentDestination> {
    let (id, name) = NOTE_AGENTS.iter().find(|(id, _)| *id == core)?;
    let model = settings
        .meetings
        .meeting_agent_models
        .get(*id)
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(ConsentDestination::installed_agent(*id, *name, model))
}

fn primary_notes_destination(settings: &AppSettings) -> ConsentDestination {
    let m = &settings.meetings;
    let core = m.builtin_note_taker().unwrap_or_default();
    if core == REMOTE_HOST {
        let mut paired_host = settings.remote.remote_engine_client.clone();
        if let Some(client) = &mut paired_host {
            client.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "host"
                        | "port"
                        | "fingerprint"
                        | "device_id"
                        | "paired_at"
                        | "via"
                        | "host_name"
                )
            });
        }
        let host = paired_host
            .as_ref()
            .and_then(|c| c.get("host_name"))
            .and_then(Value::as_str)
            .unwrap_or("your paired computer")
            .to_owned();
        return ConsentDestination {
            kind: REMOTE_HOST.to_owned(),
            paired_host,
            ..ConsentDestination::builtin_llm(REMOTE_HOST, host, "", true)
        };
    }
    if let Some(dest) = installed_destination(settings, core) {
        return dest;
    }
    let provider = match m.meeting_llm_provider.trim() {
        "" => "openrouter",
        provider => provider,
    };
    let model = match m.meeting_llm_model.trim() {
        "" => "openrouter/free",
        model => model,
    };
    model_destination(settings, provider, model)
}

fn model_destination(settings: &AppSettings, provider: &str, model: &str) -> ConsentDestination {
    let provider = match provider {
        "lmstudio" => "lm_studio",
        "local" | "local-llm" => "ollama",
        other => other,
    };
    let profile = ow_ai::llm::profiles::get_profile(
        Some(provider),
        &serde_json::to_value(settings).unwrap_or_default(),
    );
    if let Some(profile) = profile.as_ref().filter(|p| endpoints::editable(p)) {
        return endpoint_destination(profiles::snapshot_for_model(profile, model), model);
    }
    let is_remote = profile.is_none_or(|p| !p.is_local());
    ConsentDestination::builtin_llm(provider, format!("{provider} ({model})"), model, is_remote)
}

fn endpoint_destination(snapshot: TextLlmSnapshot, model: &str) -> ConsentDestination {
    let profile = snapshot.to_profile();
    let label = format!(
        "{} ({} · {model})",
        profile.name,
        profile.effective_base_url()
    );
    let mut dest = ConsentDestination::builtin_llm(&profile.id, label, model, !profile.is_local());
    dest.text_endpoint = Some(snapshot);
    dest
}

/// Reports and retries follow the note taker that actually handled this meeting.
/// Never turn a stored provider name into a program path or a new paired host.
pub fn saved_destination(
    settings: &AppSettings,
    meeting: &ow_db::meetings::Meeting,
) -> Option<ConsentDestination> {
    let primary = primary_notes_destination(settings);
    let provider = meeting.agent_provider.as_deref().unwrap_or_default().trim();
    let model = meeting.agent_model.as_deref().unwrap_or_default();
    if matches!(provider, "external_mcp" | "none")
        || (provider.is_empty()
            && matches!(
                settings.meetings.meeting_agent_core.as_str(),
                "none" | "external_mcp"
            ))
    {
        return Some(ConsentDestination {
            kind: "external_mcp".into(),
            ..ConsentDestination::builtin_llm("external_mcp", "Your own assistant", "", false)
        });
    }
    if provider.is_empty() {
        return Some(primary);
    }
    if provider == REMOTE_HOST {
        return (primary.kind == REMOTE_HOST).then_some(primary);
    }
    if let Some((id, name)) = NOTE_AGENTS.iter().find(|(id, _)| *id == provider) {
        return Some(ConsentDestination::installed_agent(*id, *name, model));
    }
    // The legacy database importer stores Python's JSON string at the same key.
    // A malformed snapshot must not fall through to an unrelated live server.
    if (profiles::is_local_server_id(provider) || provider.starts_with("custom_"))
        && let Some(meta) = meeting.metadata_json.as_deref()
    {
        let meta = serde_json::from_str::<Value>(meta).ok()?;
        if let Some(raw) = meta.get("agent_endpoint_json").filter(|raw| !raw.is_null()) {
            let snapshot = endpoints::saved_connection(provider, raw)?;
            if let Some(metadata) = &snapshot.model_metadata
                && (metadata["model"] != model
                    || metadata["protocol"] != snapshot.protocol.as_str())
            {
                return None;
            }
            return Some(endpoint_destination(snapshot, model));
        }
    }
    Some(model_destination(settings, provider, model))
}

/// Which meeting action is requesting fresh desktop confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentPurpose {
    /// Starting a new meeting with AI insights enabled.
    StartLiveInsights,
    /// Turning AI insights on mid-meeting (desktop or browser request).
    EnableLiveInsightsMidMeeting,
    /// Failing over to a backup agent mid-meeting (requires its own approval).
    BackupAgentFailover,
    /// Generating a tailored custom report for a meeting.
    CustomReport,
    /// Re-running saved AI insight steps (cleanup / final report).
    RerunInsights,
}

/// Request delivered to [`MeetingConsentGate::request_insights_consent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightsConsentRequest {
    pub meeting_id: String,
    pub meeting_title: String,
    pub purpose: ConsentPurpose,
    pub destination: ConsentDestination,
    /// `true` when the request originated from the browser dashboard rather than the desktop UI.
    pub from_dashboard: bool,
}

/// Request delivered to [`MeetingConsentGate::request_openai_speaker_pass_consent`].
///
/// Always scoped to a single saved meeting from the desktop Past Meetings action.
/// Never triggered by End, retries, dashboard routes, or saved settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerPassConsentRequest {
    pub meeting_id: String,
    pub meeting_title: String,
    pub system_audio_duration_s: u64,
    /// Always `"system_audio_only"` — microphone track, transcript, and names never leave.
    pub uploaded_scope: String,
}

impl SpeakerPassConsentRequest {
    #[must_use]
    pub fn new(
        meeting_id: impl Into<String>,
        meeting_title: impl Into<String>,
        system_audio_duration_s: u64,
    ) -> Self {
        Self {
            meeting_id: meeting_id.into(),
            meeting_title: meeting_title.into(),
            system_audio_duration_s,
            uploaded_scope: "system_audio_only".to_owned(),
        }
    }
}

/// Ephemeral, non-persisted approval proof for one meeting and one exact destination.
///
/// Deliberately does NOT implement `Serialize` for settings persistence; it lives only
/// in memory for the single meeting or single post-meeting action that obtained it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingConsentGrant {
    pub meeting_id: String,
    pub purpose: ConsentPurpose,
    pub route_key: String,
}

impl MeetingConsentGrant {
    /// Returns `true` only if this grant authorizes the exact `meeting_id` and `destination`.
    #[must_use]
    pub fn authorizes(&self, meeting_id: &str, destination: &ConsentDestination) -> bool {
        self.meeting_id == meeting_id
            && (destination.kind != REMOTE_HOST || destination.paired_host.is_some())
            && self.route_key == destination.route_key()
    }
}

/// Ephemeral proof that the user confirmed a single desktop OpenAI speaker pass upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAiSpeakerPassGrant {
    pub meeting_id: String,
    pub confirmed_desktop_action: bool,
}

/// Outcome returned by a [`MeetingConsentGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentDecision {
    Approved,
    Declined { reason: String },
}

impl ConsentDecision {
    #[must_use]
    pub fn is_approved(&self) -> bool {
        matches!(self, Self::Approved)
    }

    #[must_use]
    pub fn declined(reason: impl Into<String>) -> Self {
        Self::Declined {
            reason: reason.into(),
        }
    }
}

/// Injectable desktop confirmation seam used by `MeetingEngine`, `RefinalizeCoordinator`,
/// and the embedded `DashboardServer`.
///
/// Implementations MUST ask the user freshly for every call and NEVER auto-approve from
/// persisted settings flags (`meeting_cloud_consent_given` / `meeting_audio_upload_consent_given`).
#[async_trait]
pub trait MeetingConsentGate: Send + Sync {
    /// Ask the desktop user to confirm sending meeting text to `request.destination`.
    async fn request_insights_consent(&self, request: &InsightsConsentRequest) -> ConsentDecision;

    /// Ask the desktop user to confirm uploading ONLY the system-audio track of one saved
    /// meeting to OpenAI for speaker labeling. Defaults to declined.
    async fn request_openai_speaker_pass_consent(
        &self,
        _request: &SpeakerPassConsentRequest,
    ) -> ConsentDecision {
        ConsentDecision::declined("OpenAI speaker identification requires desktop confirmation.")
    }
}

/// Fail-closed default consent gate that denies every external transfer.
#[derive(Debug, Default)]
pub struct DenyAllConsentGate;

#[async_trait]
impl MeetingConsentGate for DenyAllConsentGate {
    async fn request_insights_consent(&self, _request: &InsightsConsentRequest) -> ConsentDecision {
        ConsentDecision::declined("AI insights stay off")
    }
}

/// Deterministic scripted consent gate for unit and integration tests.
///
/// Records every consent request received so tests can verify exact meeting IDs,
/// destination names, dashboard vs desktop origin, and that consent is re-asked
/// on every new meeting or retry without leaking across meetings.
#[derive(Default)]
pub struct ScriptedConsentGate {
    insights_decisions: Mutex<VecDeque<ConsentDecision>>,
    speaker_decisions: Mutex<VecDeque<ConsentDecision>>,
    default_insights: ConsentDecision,
    default_speaker: ConsentDecision,
    recorded_insights: Mutex<Vec<InsightsConsentRequest>>,
    recorded_speakers: Mutex<Vec<SpeakerPassConsentRequest>>,
}

impl Default for ConsentDecision {
    fn default() -> Self {
        Self::Declined {
            reason: "Declined by default.".to_owned(),
        }
    }
}

impl ScriptedConsentGate {
    /// Construct a gate that always approves insights (and declines speaker pass unless scripted).
    #[must_use]
    pub fn always_approve_insights() -> Self {
        Self {
            insights_decisions: Mutex::new(VecDeque::new()),
            speaker_decisions: Mutex::new(VecDeque::new()),
            default_insights: ConsentDecision::Approved,
            default_speaker: ConsentDecision::declined("Declined by default."),
            recorded_insights: Mutex::new(Vec::new()),
            recorded_speakers: Mutex::new(Vec::new()),
        }
    }

    /// Construct a gate that replays an exact FIFO sequence of insights decisions.
    #[must_use]
    pub fn with_insights_sequence(decisions: Vec<ConsentDecision>) -> Self {
        Self {
            insights_decisions: Mutex::new(decisions.into()),
            speaker_decisions: Mutex::new(VecDeque::new()),
            default_insights: ConsentDecision::declined("AI insights stay off"),
            default_speaker: ConsentDecision::declined("Speaker pass declined."),
            recorded_insights: Mutex::new(Vec::new()),
            recorded_speakers: Mutex::new(Vec::new()),
        }
    }

    /// Queue a decision for the next speaker-pass consent request.
    pub fn push_speaker_decision(&self, decision: ConsentDecision) {
        if let Ok(mut q) = self.speaker_decisions.lock() {
            q.push_back(decision);
        }
    }

    /// Queue a decision for the next insights consent request.
    pub fn push_insights_decision(&self, decision: ConsentDecision) {
        if let Ok(mut q) = self.insights_decisions.lock() {
            q.push_back(decision);
        }
    }

    /// Snapshot every insights consent prompt shown to the user.
    #[must_use]
    pub fn insights_requests(&self) -> Vec<InsightsConsentRequest> {
        self.recorded_insights
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Snapshot every speaker-pass consent prompt shown to the user.
    #[must_use]
    pub fn speaker_requests(&self) -> Vec<SpeakerPassConsentRequest> {
        self.recorded_speakers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl MeetingConsentGate for ScriptedConsentGate {
    async fn request_insights_consent(&self, request: &InsightsConsentRequest) -> ConsentDecision {
        if let Ok(mut rec) = self.recorded_insights.lock() {
            rec.push(request.clone());
        }
        self.insights_decisions
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| self.default_insights.clone())
    }

    async fn request_openai_speaker_pass_consent(
        &self,
        request: &SpeakerPassConsentRequest,
    ) -> ConsentDecision {
        if let Ok(mut rec) = self.recorded_speakers.lock() {
            rec.push(request.clone());
        }
        self.speaker_decisions
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| self.default_speaker.clone())
    }
}

/// Resolve the effective speaker-ID backend from saved settings.
///
/// Per `a10-openai-speakers-read-local`, a saved `openai` value ALWAYS reads as `Local`
/// so End, retries, and dashboard requests never upload meeting audio automatically.
#[must_use]
pub fn resolve_meeting_speaker_backend(settings: &AppSettings) -> MeetingSpeakerIdBackend {
    let _ = settings.meetings.meeting_speaker_id_backend;
    MeetingSpeakerIdBackend::Local
}

/// Evaluate the speaker-pass refusal message for automated paths (End / dashboard / retry).
///
/// Preserves `a24-speaker-pass-desktop-only` and `a30-dashboard-speakers-local`:
/// returns the exact skip/refusal reason while never permitting an automatic upload.
#[must_use]
pub fn automatic_speaker_pass_refusal(_settings: &AppSettings) -> &'static str {
    "Speaker identification is not set to OpenAI."
}
