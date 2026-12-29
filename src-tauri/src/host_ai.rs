//! The AI this computer does for paired ones, with its owner's own models, agents and keys.

use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ow_ai::agents::{
    AGENT_SPECS, PassRequest, default_question_agent, find_agent_spec, question_candidates,
};
use ow_ai::error::CancelToken;
use ow_ai::llm::profiles as llm_profiles;
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::{AppSettings, ReasoningEffort};
use ow_meeting::agent::charter::ActivityTick;
use ow_meeting::agent::remote::{
    copy_of_meeting, run_pass_for_client, segments_from_wire, state_from_wire,
};
use ow_meeting::diarize::SpeakerEmbedder;
use ow_remote::RemoteError;
use ow_remote::ai_host::{
    ActivitySink, AiService, Answer, AskAnswer, AskJob, HostAiProvider, ServiceState, TextJob,
    WriteUpAnswer, WriteUpJob, refused,
};
use ow_walkthrough::write_up::{build_system_charter, build_viewing_prompt, parse_document_text};
use serde_json::{Value, json};

use crate::controller::{AppController, approved_cleanup_agent, cleanup_is_an_agent};
use crate::meeting_runtime::{
    note_taker_factory, notes_are_external, notes_destination, notes_model,
};

pub(crate) struct DesktopAi {
    controller: Weak<AppController>,
}

impl DesktopAi {
    pub(crate) fn new(controller: &Arc<AppController>) -> Self {
        Self {
            controller: Arc::downgrade(controller),
        }
    }

    fn app(&self) -> Result<Arc<AppController>, RemoteError> {
        self.controller
            .upgrade()
            .ok_or_else(|| refused("unavailable", "The host is shutting down."))
    }
}

fn not_set_up(what: &str) -> RemoteError {
    refused("unavailable", format!("{what} isn't set up on the host."))
}

/// A host passes on no work to a third computer.
fn no_relay(uses_host: bool, what: &str) -> Result<(), RemoteError> {
    if uses_host {
        return Err(refused(
            "unavailable",
            format!("The host's {what} runs on another paired computer and cannot be passed on."),
        ));
    }
    Ok(())
}

/// What cleans up text here, and whether it could answer now.
fn text_state(app: &AppController, settings: &AppSettings) -> ServiceState {
    let provider = settings.ai.transcript_cleanup_provider.trim().to_owned();
    if provider == REMOTE_HOST {
        return ServiceState {
            label: "Not configured".to_owned(),
            ..ServiceState::default()
        };
    }
    let model = settings.ai.transcript_cleanup_model.trim().to_owned();
    let (available, provider, name) = if cleanup_is_an_agent(settings) {
        let agent = approved_cleanup_agent(settings).unwrap_or_default();
        let name = find_agent_spec(&agent).map_or("", |s| s.name).to_owned();
        (!agent.is_empty(), agent, name)
    } else {
        let all = serde_json::to_value(settings).unwrap_or(Value::Null);
        let name = llm_profiles::get_profile(Some(&provider), &all).map(|p| p.name);
        (
            app.cleanup_client_from(settings).is_some(),
            provider.clone(),
            name.unwrap_or(provider),
        )
    };
    ServiceState {
        available,
        label: named(&name, &model),
        provider,
        model,
    }
}

fn named(name: &str, model: &str) -> String {
    if model.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {model}")
    }
}

/// Coding agents with a program on this computer, without starting any of them.
fn agents_here() -> Vec<&'static str> {
    AGENT_SPECS
        .iter()
        .filter(|spec| crate::adapters::agent_is_on_path(spec))
        .map(|spec| spec.id)
        .collect()
}

#[async_trait]
impl HostAiProvider for DesktopAi {
    fn shares(&self, service: AiService) -> bool {
        let Ok(app) = self.app() else { return false };
        let remote = app.core_settings_snapshot().remote;
        match service {
            AiService::TextCleanup => remote.remote_host_text_cleanup,
            AiService::FastJudgments => remote.remote_host_fast_judgments,
            AiService::WalkthroughWriteup => remote.remote_host_walkthrough_writeup,
            AiService::AgentAsk => remote.remote_host_agent_ask,
            AiService::MeetingAi => remote.remote_host_meeting_ai,
        }
    }

    fn state(&self, service: AiService) -> ServiceState {
        let Ok(app) = self.app() else {
            return ServiceState::default();
        };
        let settings = app.core_settings_snapshot();
        match service {
            AiService::TextCleanup => text_state(&app, &settings),
            AiService::WalkthroughWriteup => {
                let agent = settings.walkthroughs.walkthrough_write_up_agent;
                ServiceState {
                    available: agents_here().contains(&agent.as_str()),
                    label: find_agent_spec(&agent)
                        .map_or("Not configured", |spec| spec.name)
                        .into(),
                    provider: agent,
                    model: String::new(),
                }
            }
            AiService::FastJudgments => {
                let all = serde_json::to_value(&settings).unwrap_or(Value::Null);
                let route = ow_ai::judge::route_from_settings(&all);
                if route.uses_paired_host() {
                    // The paired computer's private name is for local consent only.
                    return ServiceState {
                        label: "Not configured".to_owned(),
                        ..ServiceState::default()
                    };
                }
                let mut on = settings;
                on.meetings.typesafe_enabled = true;
                ServiceState {
                    available: app.build_fast_judge(&on).is_some(),
                    label: named(&route.name, &route.model),
                    provider: route.id,
                    model: route.model,
                }
            }
            AiService::AgentAsk => {
                let agent = question_candidates(&settings.walkthroughs.walkthrough_write_up_agent)
                    .find(|spec| crate::adapters::agent_is_on_path(spec))
                    .map_or("", |spec| spec.id);
                ServiceState {
                    available: !agent.is_empty(),
                    label: find_agent_spec(agent)
                        .map_or("No coding agent installed", |s| s.name)
                        .to_owned(),
                    provider: agent.to_owned(),
                    model: String::new(),
                }
            }
            AiService::MeetingAi => {
                let dest = notes_destination(&settings);
                let ready = match dest.kind.as_str() {
                    REMOTE_HOST => false,
                    "installed_agent" => agents_here().contains(&dest.provider_id.as_str()),
                    _ => notes_model(&dest, &settings, app.credential_store.as_ref()).is_ok(),
                };
                ServiceState {
                    available: ready && !notes_are_external(&settings),
                    provider: dest.provider_id,
                    model: dest.model,
                    label: dest.display_name,
                }
            }
        }
    }

    async fn text(&self, job: TextJob) -> Result<Answer<String>, RemoteError> {
        let app = self.app()?;
        let mut settings = app.core_settings_snapshot();
        let cleanup = &settings.ai;
        no_relay(
            cleanup.transcript_cleanup_provider.trim() == REMOTE_HOST,
            "AI cleanup",
        )?;
        if let Some(level) = &job.reasoning {
            settings.ai.transcript_cleanup_reasoning =
                serde_json::from_value(json!(level)).unwrap_or(ReasoningEffort::Off);
        }
        let about = text_state(&app, &settings);
        let value = if cleanup_is_an_agent(&settings) {
            let agent_id =
                approved_cleanup_agent(&settings).ok_or_else(|| not_set_up("AI cleanup"))?;
            let done = app
                .agent_runner()
                .run_pass(PassRequest {
                    agent_id,
                    system_prompt: job.system_prompt,
                    user_prompt: job.text,
                    model: about.model.clone(),
                    effort: String::new(),
                    timeout_s: job.deadline.as_secs_f64(),
                    cancel: CancelToken::new(),
                    tools: Vec::new(),
                })
                .await;
            if !done.ok || done.text.trim().is_empty() {
                return Err(refused("ai_failed", done.error));
            }
            done.text
        } else {
            let client = app
                .cleanup_client_from(&settings)
                .ok_or_else(|| not_set_up("AI cleanup"))?;
            let done = client
                .cleanup(
                    &job.text,
                    &job.system_prompt,
                    Some(job.timeout.as_secs_f64()),
                    Some(job.deadline.as_secs_f64()),
                    &CancelToken::new(),
                )
                .await;
            if let Some(why) = done.error {
                return Err(refused("ai_failed", why));
            }
            done.text
        };
        Ok(Answer {
            value,
            provider: about.provider,
            model: about.model,
        })
    }

    async fn judge(
        &self,
        state: Value,
        questions: Value,
        timeout: Duration,
    ) -> Result<Answer<Value>, RemoteError> {
        let app = self.app()?;
        let mut settings = app.core_settings_snapshot();
        // The switch for judgments here is about this computer's own features.
        settings.meetings.typesafe_enabled = true;
        // Validate the same settings snapshot the judge will use. A route can
        // change while the host is handling a request from another computer.
        let route = ow_ai::judge::route_from_settings(
            &serde_json::to_value(&settings).unwrap_or(Value::Null),
        );
        no_relay(route.uses_paired_host(), "fast judgments")?;
        let judge = app
            .build_fast_judge(&settings)
            .ok_or_else(|| not_set_up("Fast judgments"))?;
        let value = judge
            .judge(
                &state,
                &questions,
                Some(timeout.as_secs_f64()),
                &CancelToken::new(),
            )
            .await
            .ok_or_else(|| {
                refused(
                    "ai_failed",
                    "The host fast-judgment model did not return a valid answer.",
                )
            })?;
        Ok(Answer {
            value,
            provider: route.id,
            model: judge.model(),
        })
    }

    async fn ask(&self, job: AskJob) -> Result<AskAnswer, RemoteError> {
        let app = self.app()?;
        let wanted = job.agent.trim();
        let runner = app.agent_runner();
        let agent = if wanted.is_empty() || wanted == REMOTE_HOST {
            let preferred = app
                .core_settings_snapshot()
                .walkthroughs
                .walkthrough_write_up_agent;
            default_question_agent(runner.as_ref(), &preferred)
                .await
                .ok_or_else(|| not_set_up("A coding agent"))?
                .to_owned()
        } else if find_agent_spec(wanted).is_some() {
            wanted.to_owned()
        } else {
            return Err(RemoteError::InvalidInput(
                "Choose Claude Code, Codex or OpenCode.".to_owned(),
            ));
        };
        let done =
            ow_ai::agents::quick_answer(runner.as_ref(), &agent, job.text, job.model, job.timeout)
                .await;
        Ok(AskAnswer {
            ok: done.ok,
            output: done.text,
            message: done.error,
            stopped: done.canceled,
            agent,
        })
    }

    async fn write_up(&self, job: WriteUpJob) -> Result<WriteUpAnswer, RemoteError> {
        let app = self.app()?;
        let agent = app
            .core_settings_snapshot()
            .walkthroughs
            .walkthrough_write_up_agent;
        no_relay(agent == REMOTE_HOST, "walkthrough agent")?;
        // Host cancellation aborts this future. Wake runners that delegate
        // work to a separate worker in addition to dropping the agent future.
        struct StopAgent(CancelToken);
        impl Drop for StopAgent {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let stop = StopAgent(CancelToken::new());
        write_document(app.agent_runner(), &agent, job, stop.0.clone()).await
    }

    async fn meeting_turn(
        &self,
        request: Value,
        activity: ActivitySink,
    ) -> Result<Value, RemoteError> {
        let app = self.app()?;
        let dest = notes_destination(&app.core_settings_snapshot());
        no_relay(dest.kind == REMOTE_HOST, "meeting AI")?;
        let llm = app
            .llm_client
            .clone()
            .ok_or_else(|| not_set_up("Meeting AI"))?;
        let core = note_taker_factory(
            llm,
            Arc::clone(&app.credential_store),
            Arc::clone(&app.settings),
            Arc::clone(&app.installed_agent_runner),
            Arc::clone(&app.remote_ai),
        )(&dest)
        .map_err(|err| refused("unavailable", err.to_string()))?;
        let show = Arc::new(move |tick: ActivityTick| {
            activity(json!({
                "kind": tick.kind,
                "label": tick.label,
                "tool": tick.tool_name.unwrap_or_default(),
                "pass_kind": "",
                "ts": chrono::Utc::now().to_rfc3339(),
            }));
        });
        Ok(run_pass_for_client(core, &request, Some(show)).await)
    }

    async fn meeting_report(&self, request: Value) -> Result<Value, RemoteError> {
        let app = self.app()?;
        let settings = app.core_settings_snapshot();
        let dest = notes_destination(&settings);
        no_relay(dest.kind == REMOTE_HOST, "meeting AI")?;
        // A paired request may read only the supplied meeting. Never include this host's
        // own meeting history or local knowledge folder.
        if notes_are_external(&settings) {
            return Err(not_set_up("Meeting AI"));
        }
        let runner = app
            .report_runner(&dest)
            .map_err(|err| refused("unavailable", err.to_string()))?;
        let store = copy_of_meeting(
            &request,
            &state_from_wire(&request),
            &segments_from_wire(&request["segments"]),
        );
        let report = runner
            .generate(&store, request["request"].as_str().unwrap_or_default())
            .await
            .map_err(|err| refused("ai_failed", err.to_string()))?;
        Ok(json!({
            "markdown": report.markdown,
            "title": report.title,
            "sources": {},
            "usage": {},
        }))
    }

    fn can_tell_speakers(&self) -> bool {
        self.app()
            .is_ok_and(|app| app.speaker_embedder.is_available())
    }

    async fn speaker_embedding(&self, audio: Vec<f32>) -> Result<Option<Vec<f32>>, RemoteError> {
        let embedder = self.app()?.speaker_embedder.clone();
        if !embedder.is_available() {
            return Err(not_set_up("Speaker identification"));
        }
        tokio::task::spawn_blocking(move || embedder.embed(&audio))
            .await
            .map_err(|err| RemoteError::Protocol(err.to_string()))?
            .map_err(|err| refused("unavailable", err.to_string()))
    }
}

/// Local and paired guides use the same attachment-only agent path. No
/// cleanup credentials, file-reading tools, or action servers are inherited.
pub(crate) async fn write_document(
    runner: Arc<dyn ow_ai::agents::InstalledAgentRunner>,
    agent: &str,
    job: WriteUpJob,
    cancel: CancelToken,
) -> Result<WriteUpAnswer, RemoteError> {
    let notes: Vec<_> = job
        .notes
        .iter()
        .map(|(text, section)| ow_walkthrough::Note {
            text: text.clone(),
            section: *section,
        })
        .collect();
    let paths = job
        .shots
        .iter()
        .map(|name| {
            if !ow_walkthrough::storage::is_valid_shot_name(name) {
                return Err(refused("invalid_request", "Invalid screenshot filename"));
            }
            ow_walkthrough::storage::local_file(&job.folder, name)
                .map_err(|_| refused("invalid_request", "Missing screenshot"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let request = PassRequest {
        agent_id: agent.into(),
        system_prompt: build_system_charter("viewing", job.follow_notes, !notes.is_empty()),
        user_prompt: build_viewing_prompt(
            &job.instructions,
            &job.markdown,
            &job.shots,
            job.duration_s,
            &notes,
        ),
        model: String::new(),
        effort: String::new(),
        timeout_s: ow_walkthrough::write_up::WRITE_UP_TIMEOUT_S,
        tools: Vec::new(),
        cancel: cancel.clone(),
    };
    let answer = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(refused("canceled", "canceled")),
        answer = runner.run_document_pass(request, paths) => answer,
    };
    if answer.canceled {
        return Err(refused("canceled", "canceled"));
    }
    if !answer.ok {
        return Err(refused(
            "ai_failed",
            if answer.error.is_empty() {
                "Walkthrough write-up failed".into()
            } else {
                answer.error
            },
        ));
    }
    let (markdown, look) = parse_document_text(&answer.text, &job.shots);
    if markdown.is_empty() {
        return Err(refused("ai_failed", "The agent sent back no document."));
    }
    Ok(WriteUpAnswer {
        markdown,
        text_color: look.text_color,
        heading_color: look.heading_color,
        font: look.font,
    })
}
