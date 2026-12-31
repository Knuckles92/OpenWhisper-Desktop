//! Which computer does each AI job: this one, or the paired host.
//!
//! The jobs live in unrelated settings (a provider, an agent), so this is where they read as one
//! question. Moving a job to the host remembers what did it here, so moving it back restores
//! that. Follows `services/remote_asr/routes.py`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::settings::{MeetingAsrSource, MeetingSpeakerIdBackend, TypeSafeProvider};
use crate::{AppSettings, catalog};

/// Bind a recording to the selected speech service, without retaining keys
/// or permission to use a different pairing after a reconnect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NarrationTarget {
    Local,
    Paired(String),
    Server {
        endpoint: String,
        url: Option<String>,
        model: String,
    },
}

impl NarrationTarget {
    pub fn selected(s: &AppSettings, today: &str) -> Result<Self, String> {
        match s.speech.selected_model.as_str() {
            "remote" => s
                .paired_fingerprint()
                .map(|fp| Self::Paired(fp.to_lowercase()))
                .ok_or_else(|| "Pair a computer before recording a walkthrough.".into()),
            "api" | "openai_api" => {
                let (ep, model) = crate::speech_endpoints::current(&s.speech, today);
                if ep.id != s.speech.api_transcription_endpoint {
                    return Err("The configured speech service is unavailable.".into());
                }
                Ok(Self::Server {
                    endpoint: ep.id,
                    url: ep.base_url,
                    model,
                })
            }
            _ => Ok(Self::Local),
        }
    }
}

/// The client chooses a concrete set of jobs. Newly advertised services never
/// join a pending "Send all" request and storage is not a routable job.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RouteChange {
    pub fingerprint: String,
    pub to_host: bool,
    pub dictation: bool,
    pub meetings: bool,
    pub ai: Vec<HostJob>,
    /// What the user saw when choosing the combined Meeting AI row.
    pub meeting_services: Option<MeetingServices>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingServices {
    pub notes: bool,
    pub speakers: bool,
}

impl MeetingServices {
    pub fn offered(capabilities: &Value) -> Self {
        Self {
            notes: capabilities["meeting_ai"] == true,
            speakers: capabilities["speaker_diarization"] == true,
        }
    }

    pub fn routed(settings: &AppSettings) -> Self {
        Self {
            notes: settings.meetings.meeting_agent_core == REMOTE_HOST,
            speakers: settings.meetings.meeting_speaker_id_backend
                == MeetingSpeakerIdBackend::RemoteHost,
        }
    }

    fn any(self) -> bool {
        self.notes || self.speakers
    }
}

impl AppSettings {
    /// Apply installation capabilities after loading or resetting a profile.
    /// Never grant a meeting route to whichever computer happens to be paired.
    pub fn use_client_edition(&mut self) {
        self.general.host_mode = false;
        self.remote.remote_host_enabled = false;
        self.speech.selected_model = match self.speech.selected_model.as_str() {
            "api" | "openai_api" => "api",
            _ => "remote",
        }
        .into();
        if self.effective_meeting_speaker_id_backend() == MeetingSpeakerIdBackend::Local {
            self.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::Off;
        }
        // Unpairing also restores choices saved by an earlier full install.
        // No local recognizer exists here, so use the normal Off fallback.
        if let Some(saved) = self
            .remote
            .remote_route_previous
            .get_mut("meeting_ai")
            .and_then(Value::as_object_mut)
        {
            saved.remove("meeting_speaker_id_backend");
        }
        if !self.meeting_on_host() {
            self.meetings.meeting_remote_fingerprint.clear();
        }
    }

    /// Validate direct settings edits as well as updates from a desktop form.
    /// A client may have no meeting route yet. Only selection of a new route
    /// needs a current fingerprint, so unpairing is always possible.
    pub fn validate_client_change(&self, next: &Self) -> Result<(), String> {
        if next.general.host_mode || next.remote.remote_host_enabled {
            return Err("Host Mode and sharing require the full edition of RustyWhisper.".into());
        }
        if !matches!(next.speech.selected_model.as_str(), "remote" | "api") {
            return Err("Choose a paired host or Speech API in RustyWhisper Client.".into());
        }
        let old = &self.meetings;
        let new = &next.meetings;
        if next.effective_meeting_speaker_id_backend() == MeetingSpeakerIdBackend::Local {
            return Err(
                "On-device speaker identification requires the full edition of RustyWhisper."
                    .into(),
            );
        }
        if new.meeting_speaker_id_backend == MeetingSpeakerIdBackend::RemoteHost
            && old.meeting_speaker_id_backend != MeetingSpeakerIdBackend::RemoteHost
            && next.paired_fingerprint().is_none()
        {
            return Err("Pair a computer before choosing host speaker identification.".into());
        }
        if (old.meeting_asr_source != new.meeting_asr_source
            || old.meeting_speech_separate != new.meeting_speech_separate
            || old.meeting_asr_model != new.meeting_asr_model)
            && !next.meeting_on_host()
        {
            return Err("Choose a paired computer for meetings in Remote engine.".into());
        }
        Ok(())
    }

    pub fn paired_fingerprint(&self) -> Option<&str> {
        self.remote
            .remote_engine_client
            .as_ref()?
            .get("fingerprint")?
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    /// All engine choosers use this, including quick record and guided setup.
    pub fn select_dictation_backend(&mut self, backend: &str) {
        if backend == "remote" && self.speech.selected_model != "remote" {
            self.remote
                .remote_route_previous
                .insert("dictation".into(), json!(self.speech.selected_model));
        }
        self.speech.selected_model = backend.to_owned();
    }

    pub fn own_dictation_backend(&self, client_only: bool) -> &str {
        if client_only {
            return "api";
        }
        if self.speech.selected_model != "remote" {
            return &self.speech.selected_model;
        }
        self.remote
            .remote_route_previous
            .get("dictation")
            .and_then(Value::as_str)
            .filter(|v| *v == "api" || catalog::is_local_backend(v))
            .unwrap_or("parakeet_unified")
    }

    pub fn meeting_on_host(&self) -> bool {
        self.meetings.meeting_speech_separate
            && self.meetings.meeting_asr_source == MeetingAsrSource::Remote
            && self
                .paired_fingerprint()
                .is_some_and(|fp| fp == self.meetings.meeting_remote_fingerprint)
    }

    /// This pins a preference only. Each meeting still requests live audio consent.
    pub fn pin_meeting_host(&mut self) {
        self.meetings.meeting_remote_fingerprint = if self.meetings.meeting_speech_separate
            && self.meetings.meeting_asr_source == MeetingAsrSource::Remote
        {
            self.paired_fingerprint().unwrap_or_default().to_owned()
        } else {
            String::new()
        };
    }

    /// Changing an address or renewing the token for the same host keeps its
    /// routes. Python fingerprints may use a different hex case.
    pub fn replace_paired_client(
        &mut self,
        client: Option<std::collections::BTreeMap<String, Value>>,
    ) {
        let previous = self.paired_fingerprint().map(str::to_owned);
        self.remote.remote_engine_client = client;
        let same_host = previous
            .as_deref()
            .zip(self.paired_fingerprint())
            .is_some_and(|(old, new)| old.eq_ignore_ascii_case(new));
        if !same_host {
            self.clear_paired_jobs();
        } else if previous.as_deref() == Some(self.meetings.meeting_remote_fingerprint.as_str()) {
            self.pin_meeting_host();
        }
    }

    /// A new host must not inherit the old host's jobs, even when a feature
    /// is temporarily switched off. Keep the last local speech model.
    fn clear_paired_jobs(&mut self) {
        self.clear_meeting_host();
        for job in HostJob::ALL {
            job.route(self, None);
        }
    }

    /// Remove preferences tied to an old pairing. Keep its last local model.
    fn clear_meeting_host(&mut self) {
        if self.meetings.meeting_asr_source == MeetingAsrSource::Remote {
            self.meetings.meeting_asr_source = MeetingAsrSource::Local;
        }
        self.meetings.meeting_remote_fingerprint.clear();
    }
}

impl RouteChange {
    pub fn apply(
        &self,
        current: &AppSettings,
        offers: &Value,
        client_only: bool,
    ) -> Result<AppSettings, String> {
        if current.paired_fingerprint() != Some(self.fingerprint.as_str()) {
            return Err("The paired computer changed. Check the connection and try again.".into());
        }
        let mut next = current.clone();
        if self.dictation {
            next.select_dictation_backend(if self.to_host {
                "remote"
            } else {
                current.own_dictation_backend(client_only)
            });
        }
        if self.meetings {
            if client_only && !self.to_host {
                return Err("The Client edition needs a paired speech engine for meetings.".into());
            }
            next.meetings.meeting_speech_separate = true;
            next.meetings.meeting_asr_source = if self.to_host {
                MeetingAsrSource::Remote
            } else {
                MeetingAsrSource::Local
            };
            next.pin_meeting_host();
        }
        for job in &self.ai {
            if self.to_host && !job.offered(offers) {
                return Err(
                    "This computer doesn't share this yet. Check its Remote engine settings."
                        .into(),
                );
            }
            if self.to_host
                && *job == HostJob::MeetingAi
                && self
                    .meeting_services
                    .is_some_and(|shown| shown != MeetingServices::offered(offers))
            {
                return Err(
                    "The host's meeting services changed. Check the list and try again.".into(),
                );
            }
            if self.to_host || job.on_host(&next) {
                job.route(&mut next, self.to_host.then_some(offers));
            }
        }
        Ok(next)
    }
}

/// The provider value that means "the paired host".
pub const REMOTE_HOST: &str = "remote_host";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HostJob {
    TextCleanup,
    FastJudgments,
    WalkthroughWriteup,
    MeetingAi,
}

impl HostJob {
    pub const ALL: [Self; 4] = [
        Self::TextCleanup,
        Self::FastJudgments,
        Self::WalkthroughWriteup,
        Self::MeetingAi,
    ];

    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::TextCleanup => "text_cleanup",
            Self::FastJudgments => "fast_judgments",
            Self::WalkthroughWriteup => "walkthrough_writeup",
            Self::MeetingAi => "meeting_ai",
        }
    }

    /// Whether the paired host does this job for this computer now.
    #[must_use]
    pub fn on_host(self, settings: &AppSettings) -> bool {
        let m = &settings.meetings;
        match self {
            Self::TextCleanup => {
                settings.ai.transcript_cleanup_enabled
                    && settings.ai.transcript_cleanup_provider == REMOTE_HOST
            }
            Self::FastJudgments => {
                m.typesafe_enabled && m.typesafe_provider == TypeSafeProvider::RemoteHost
            }
            Self::WalkthroughWriteup => {
                settings.walkthroughs.walkthrough_write_up
                    && settings.walkthroughs.walkthrough_write_up_agent == REMOTE_HOST
            }
            Self::MeetingAi => MeetingServices::routed(settings).any(),
        }
    }

    #[must_use]
    pub fn runs_here(self, settings: &AppSettings) -> bool {
        !self.on_host(settings)
            && match self {
                Self::TextCleanup => settings.ai.transcript_cleanup_enabled,
                Self::FastJudgments => settings.meetings.typesafe_enabled,
                Self::WalkthroughWriteup => settings.walkthroughs.walkthrough_write_up,
                Self::MeetingAi => settings.meetings.meeting_agent_core != "none",
            }
    }

    /// Whether the host said it does this job, going by its `ready.capabilities`.
    #[must_use]
    pub fn offered(self, capabilities: &Value) -> bool {
        match self {
            Self::MeetingAi => MeetingServices::offered(capabilities).any(),
            _ => capabilities[self.key()] == true,
        }
    }

    /// Edit just this job and its Python-compatible entry in remote_route_previous.
    /// Passing no offers returns the job to its previous local provider.
    fn route(self, settings: &mut AppSettings, offers: Option<&Value>) {
        let previous = &mut settings.remote.remote_route_previous;
        let mut job = JobPreferences {
            sending: offers.is_some(),
            saved: match previous.remove(self.key()) {
                Some(Value::Object(saved)) => saved,
                _ => Map::new(),
            },
        };
        let m = &mut settings.meetings;
        match self {
            Self::TextCleanup => job.provider(
                "transcript_cleanup_provider",
                &mut settings.ai.transcript_cleanup_provider,
                REMOTE_HOST.into(),
                "openrouter".into(),
                Some((
                    "transcript_cleanup_enabled",
                    &mut settings.ai.transcript_cleanup_enabled,
                )),
            ),
            Self::FastJudgments => job.provider(
                "typesafe_provider",
                &mut m.typesafe_provider,
                TypeSafeProvider::RemoteHost,
                TypeSafeProvider::TypeSafe,
                Some(("typesafe_enabled", &mut m.typesafe_enabled)),
            ),
            Self::WalkthroughWriteup => job.provider(
                "walkthrough_write_up_agent",
                &mut settings.walkthroughs.walkthrough_write_up_agent,
                REMOTE_HOST.into(),
                "claude_code".into(),
                Some((
                    "walkthrough_write_up",
                    &mut settings.walkthroughs.walkthrough_write_up,
                )),
            ),
            Self::MeetingAi => {
                if offers.is_none_or(|caps| caps["meeting_ai"] == true) {
                    job.provider(
                        "meeting_agent_core",
                        &mut m.meeting_agent_core,
                        REMOTE_HOST.into(),
                        "pi".into(),
                        None,
                    );
                }
                if offers.is_none_or(|caps| caps["speaker_diarization"] == true) {
                    job.provider(
                        "meeting_speaker_id_backend",
                        &mut m.meeting_speaker_id_backend,
                        MeetingSpeakerIdBackend::RemoteHost,
                        MeetingSpeakerIdBackend::Off,
                        None,
                    );
                }
            }
        }
        if job.sending && !job.saved.is_empty() {
            previous.insert(self.key().into(), Value::Object(job.saved));
        }
    }

    #[must_use]
    pub fn sent_to_host(self, settings: &AppSettings, capabilities: &Value) -> Option<AppSettings> {
        if !self.offered(capabilities) {
            return None;
        }
        let mut next = settings.clone();
        self.route(&mut next, Some(capabilities));
        Some(next)
    }

    #[must_use]
    pub fn brought_back(self, settings: &AppSettings) -> Option<AppSettings> {
        let mut next = settings.clone();
        if self.on_host(settings) {
            self.route(&mut next, None);
        }
        Some(next)
    }
}

struct JobPreferences {
    sending: bool,
    saved: Map<String, Value>,
}

impl JobPreferences {
    fn provider<T: Serialize + serde::de::DeserializeOwned + PartialEq>(
        &mut self,
        key: &str,
        provider: &mut T,
        remote: T,
        fallback: T,
        switch: Option<(&str, &mut bool)>,
    ) {
        if self.sending {
            if let Some((name, enabled)) = switch {
                if *provider != remote || !*enabled {
                    self.saved.insert(name.into(), json!(*enabled));
                }
                *enabled = true;
            }
            if *provider != remote {
                self.saved.insert(key.into(), json!(*provider));
                *provider = remote;
            }
        } else if *provider == remote {
            let local = self
                .saved
                .remove(key)
                .filter(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.trim().is_empty() && s != REMOTE_HOST)
                })
                .and_then(|v| serde_json::from_value::<T>(v).ok());
            // A missing or invalid memory must never activate a guessed provider.
            if let Some((name, enabled)) = switch {
                *enabled =
                    *enabled && local.is_some() && self.saved.get(name) == Some(&Value::Bool(true));
            }
            *provider = local.unwrap_or(fallback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_unpair_does_not_restore_a_local_recognizer_from_the_full_install() {
        for local in [
            MeetingSpeakerIdBackend::Local,
            MeetingSpeakerIdBackend::OpenAi,
        ] {
            let mut settings = AppSettings::default();
            settings.meetings.meeting_speaker_id_backend = local;
            settings.meetings.meeting_agent_core = "none".into();
            let mut moved = HostJob::MeetingAi
                .sent_to_host(
                    &settings,
                    &json!({"meeting_ai":true,"speaker_diarization":true}),
                )
                .unwrap();
            moved.use_client_edition();
            assert_eq!(
                moved.effective_meeting_speaker_id_backend(),
                MeetingSpeakerIdBackend::RemoteHost
            );
            moved.replace_paired_client(None);
            assert_eq!(
                moved.effective_meeting_speaker_id_backend(),
                MeetingSpeakerIdBackend::Off
            );
            assert_eq!(moved.meetings.meeting_agent_core, "none");
            settings.use_client_edition();
            assert_eq!(
                settings.effective_meeting_speaker_id_backend(),
                MeetingSpeakerIdBackend::Off
            );
            let mut invalid = settings.clone();
            invalid.meetings.meeting_speaker_id_backend = local;
            assert!(settings.validate_client_change(&invalid).is_err());
        }
    }

    #[test]
    fn walkthrough_destination_requires_the_same_pairing_and_endpoint() {
        let mut s = AppSettings::default();
        let route = |s: &AppSettings| NarrationTarget::selected(s, "2026-12-29");
        s.select_dictation_backend("remote");
        assert!(route(&s).is_err());
        s.replace_paired_client(Some(
            serde_json::from_value(json!({"fingerprint":"first"})).unwrap(),
        ));
        let bound = route(&s).unwrap();
        s.replace_paired_client(Some(
            serde_json::from_value(json!({"fingerprint":"second"})).unwrap(),
        ));
        assert_ne!(route(&s).unwrap(), bound);
        s.select_dictation_backend("api");
        s.speech.api_transcription_endpoint = "unknown-destination".into();
        assert!(route(&s).is_err());
    }

    #[test]
    fn dictation_remembers_each_backend_without_moving_meeting_speech() {
        let mut settings = AppSettings::default();
        for engine in ["moonshine", "api", "parakeet_unified", "cohere_transcribe"] {
            settings.select_dictation_backend(engine);
            settings.select_dictation_backend("remote");
            settings.select_dictation_backend("remote");
            assert_eq!(settings.own_dictation_backend(false), engine);
            assert_eq!(settings.own_dictation_backend(true), "api");
            assert!(!settings.meeting_on_host());
            assert_eq!(settings.remote.remote_route_previous["dictation"], engine);
        }
        settings
            .remote
            .remote_route_previous
            .insert("dictation".into(), json!("invalid"));
        assert_eq!(settings.own_dictation_backend(false), "parakeet_unified");
    }

    #[test]
    fn meeting_routes_pin_only_the_paired_host_and_keep_the_local_model() {
        let mut settings = AppSettings::default();
        settings.remote.remote_engine_client =
            Some(serde_json::from_value(json!({"fingerprint":"alpha"})).unwrap());
        settings.meetings.meeting_asr_model = "small".into();
        let mut change = RouteChange {
            fingerprint: "alpha".into(),
            to_host: true,
            meetings: true,
            dictation: false,
            ai: Vec::new(),
            meeting_services: None,
        };
        let moved = change.apply(&settings, &Value::Null, false).unwrap();
        assert!(moved.meeting_on_host());
        assert_eq!(moved.speech.selected_model, settings.speech.selected_model);
        assert_eq!(moved.meetings.meeting_remote_fingerprint, "alpha");
        change.to_host = false;
        assert!(change.apply(&moved, &Value::Null, true).is_err());
        let back = change.apply(&moved, &Value::Null, false).unwrap();
        assert!(!back.meeting_on_host());
        assert!(back.meetings.meeting_remote_fingerprint.is_empty());
        assert_eq!(back.meetings.meeting_asr_model, "small");
        let own = settings
            .with_ui_patch(
                json!({"meeting_asr_source":"remote","meeting_speech_separate":true})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
        assert!(own.meeting_on_host());
        let mut other = own;
        other.remote.remote_engine_client =
            Some(serde_json::from_value(json!({"fingerprint":"beta"})).unwrap());
        assert!(!other.meeting_on_host());
        assert!(change.apply(&other, &Value::Null, false).is_err());
    }

    #[test]
    fn meeting_ai_restores_each_half_when_the_host_adds_an_offer() {
        let mut settings = AppSettings::default();
        settings.meetings.meeting_agent_core = "claude_code".into();
        let job = HostJob::MeetingAi;
        let partial = job
            .sent_to_host(&settings, &json!({"meeting_ai":true}))
            .unwrap();
        let full = job
            .sent_to_host(
                &partial,
                &json!({"meeting_ai":true,"speaker_diarization":true}),
            )
            .unwrap();
        let back = job.brought_back(&full).unwrap();
        assert_eq!(back.meetings, settings.meetings);
        assert!(!job.on_host(&back));
        assert!(job.runs_here(&back));
    }

    #[test]
    fn a_job_goes_to_the_host_and_comes_back_as_it_was() {
        let mut settings = AppSettings::default();
        settings.ai.transcript_cleanup_enabled = true;
        settings.ai.transcript_cleanup_provider = "ollama".to_owned();
        let job = HostJob::TextCleanup;
        let offers = json!({ "text_cleanup": true });
        let there = job.sent_to_host(&settings, &offers).unwrap();
        assert!(job.on_host(&there));
        // Sending it twice must not make the host what it goes back to.
        let there = job.sent_to_host(&there, &offers).unwrap();
        let back = job.brought_back(&there).unwrap();
        assert!(!job.on_host(&back));
        assert!(back.ai.transcript_cleanup_enabled);
        assert_eq!(back.ai.transcript_cleanup_provider, "ollama");
        assert!(job.sent_to_host(&settings, &json!({})).is_none());
    }

    #[test]
    fn a_job_that_was_off_here_is_off_again() {
        let job = HostJob::FastJudgments;
        let there = job
            .sent_to_host(&AppSettings::default(), &json!({ "fast_judgments": true }))
            .unwrap();
        assert!(there.meetings.typesafe_enabled);
        let back = job.brought_back(&there).unwrap();
        assert!(!back.meetings.typesafe_enabled);
        assert_eq!(back.meetings.typesafe_provider, Default::default());
    }

    #[test]
    fn clearing_a_pairing_restores_each_local_choice_and_keeps_disabled_jobs_off() {
        let mut settings = AppSettings::default();
        settings.remote.remote_engine_client =
            Some(serde_json::from_value(json!({"fingerprint":"alpha"})).unwrap());
        settings.ai.transcript_cleanup_enabled = true;
        settings.ai.transcript_cleanup_provider = "ollama".into();
        settings.meetings.typesafe_enabled = true;
        settings.meetings.typesafe_provider = TypeSafeProvider::OpenAi;
        settings.walkthroughs.walkthrough_write_up = false;
        settings.walkthroughs.walkthrough_write_up_agent = "codex".into();
        settings.meetings.meeting_agent_core = "none".into();
        settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
        let capabilities = json!({"meeting_ai":true, "speaker_diarization":true,
            "walkthrough_writeup":true, "fast_judgments":true, "text_cleanup":true});
        let change = RouteChange {
            fingerprint: "alpha".into(),
            to_host: true,
            meetings: true,
            dictation: false,
            ai: HostJob::ALL.to_vec(),
            meeting_services: Some(MeetingServices::offered(&capabilities)),
        };
        let mut stale = change.clone();
        stale.meeting_services = Some(MeetingServices {
            notes: true,
            speakers: false,
        });
        assert!(stale.apply(&settings, &capabilities, false).is_err());
        let mut moved = change.apply(&settings, &capabilities, false).unwrap();
        assert!(HostJob::ALL.into_iter().all(|j| j.on_host(&moved)));
        assert_eq!(
            moved.remote.remote_route_previous["fast_judgments"],
            json!({"typesafe_provider":"openai", "typesafe_enabled":true})
        );
        assert_eq!(
            moved.remote.remote_route_previous["meeting_ai"],
            json!({"meeting_agent_core":"none", "meeting_speaker_id_backend":"openai"})
        );
        moved.meetings.typesafe_enabled = false;
        moved.clear_paired_jobs();
        assert!(!moved.meeting_on_host());
        assert!(moved.remote.remote_route_previous.is_empty());
        assert_eq!(moved.ai, settings.ai);
        assert_eq!(moved.walkthroughs, settings.walkthroughs);
        assert_eq!(moved.meetings.typesafe_provider, TypeSafeProvider::OpenAi);
        assert!(!moved.meetings.typesafe_enabled);
        assert_eq!(moved.meetings.meeting_agent_core, "none");
        assert_eq!(
            moved.meetings.meeting_speaker_id_backend,
            MeetingSpeakerIdBackend::OpenAi
        );
    }

    #[test]
    fn invalid_saved_providers_do_not_block_returning_a_job() {
        let mut settings = AppSettings::default();
        settings.meetings.typesafe_enabled = true;
        settings.meetings.typesafe_provider = TypeSafeProvider::RemoteHost;
        for bad in [
            json!(42),
            json!("unknown"),
            json!("remote_host"),
            Value::Null,
        ] {
            settings.remote.remote_route_previous.insert(
                "fast_judgments".into(),
                json!({"typesafe_enabled": true,"typesafe_provider":bad}),
            );
            let back = HostJob::FastJudgments.brought_back(&settings).unwrap();
            assert!(!back.meetings.typesafe_enabled);
            assert_eq!(back.meetings.typesafe_provider, TypeSafeProvider::TypeSafe);
        }
    }

    #[test]
    fn meeting_ai_moves_only_what_the_host_does() {
        let job = HostJob::MeetingAi;
        let there = job
            .sent_to_host(
                &AppSettings::default(),
                &json!({ "meeting_ai": true, "speaker_diarization": false }),
            )
            .unwrap();
        assert_eq!(there.meetings.meeting_agent_core, REMOTE_HOST);
        assert_eq!(
            there.meetings.meeting_speaker_id_backend,
            crate::settings::MeetingSpeakerIdBackend::Local
        );
        let back = job.brought_back(&there).unwrap();
        assert_eq!(back.meetings.meeting_agent_core, "pi");
    }
}
