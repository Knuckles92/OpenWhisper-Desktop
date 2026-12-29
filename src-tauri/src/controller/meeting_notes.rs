//! Meeting insights, reports, questions and repeated steps.

use super::*;

use ow_ai::error::CancelToken as AiCancelToken;
use ow_ai::judge::FastJudge;
use ow_core::host_jobs::REMOTE_HOST;
use ow_meeting::agent::tools::ReadSourceProvider;
use ow_meeting::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest,
};
use ow_meeting::diarize::{
    OpenAiSpeakerUploader, ReqwestOpenAiSpeakerUploader, confirm_desktop_openai_speaker_pass,
    run_explicit_openai_speaker_pass,
};
use ow_meeting::engine::AgentCoreFactory;
use ow_meeting::intel::knowledge::{CombinedReadSources, KnowledgeFolderIndex};
use ow_meeting::intel::recall::MeetingRecallService;
use ow_meeting::intel::reports::{CustomReportRunner, MAX_REPORT_REQUEST_CHARS};
use ow_meeting::state::MeetingStateStore;
use ow_meeting::web::routes::RerunCoreFactory;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

impl ow_meeting::agent::tools::ReadSourceProvider for DynamicMeetingReadSources {
    fn search_past_meetings_for(
        &self,
        current_meeting_id: &str,
        query: &str,
        meeting_id: Option<&str>,
        limit: usize,
    ) -> Value {
        let s = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let recall = s.meetings.meeting_past_recall_enabled.then(|| {
            Arc::new(ow_meeting::intel::recall::MeetingRecallService::new(
                Arc::clone(&self.meetings_repo),
            ))
        });
        let combined = ow_meeting::intel::knowledge::CombinedReadSources::new(
            current_meeting_id,
            recall,
            None,
        );
        combined.search_past_meetings(query, meeting_id, limit)
    }

    fn search_context_files(
        &self,
        query: &str,
        relative_path: Option<&str>,
        limit: usize,
    ) -> Value {
        let s = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let knowledge = Some(s.meetings.meeting_context_folder_path.trim())
            .filter(|path| s.meetings.meeting_context_folder_enabled && !path.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .map(ow_meeting::intel::knowledge::KnowledgeFolderIndex::new);
        let combined = ow_meeting::intel::knowledge::CombinedReadSources::new("", None, knowledge);
        combined.search_context_files(query, relative_path, limit)
    }
}

/// Bundled intelligence dependencies wired into `ow_meeting::web::routes::DashboardState`.
pub struct DashboardIntelligenceWiring {
    pub insights_destination: Option<ConsentDestination>,
    pub fast_judge: Option<Arc<dyn FastJudge>>,
    pub report_runner: Option<Arc<CustomReportRunner>>,
    pub rerun_core_factory: Option<RerunCoreFactory>,
    pub read_sources: Option<Arc<dyn ReadSourceProvider>>,
}

impl AppController {
    /// Resolve the currently configured Meeting AI insights destination from settings.
    #[must_use]
    pub fn configured_meeting_insights_destination(&self) -> ConsentDestination {
        crate::meeting_runtime::notes_destination(&self.core_settings_snapshot())
    }

    /// Build a strictly device-local [`FastJudge`] (`a29-local-meeting-judgments`) when a local
    /// loopback LLM endpoint is configured. Never returns a cloud judge for meeting features.
    #[must_use]
    pub fn build_local_fast_judge(&self) -> Option<Arc<dyn FastJudge>> {
        let s = self.core_settings_snapshot();
        build_local_fast_judge_from(
            self.llm_client.as_ref(),
            self.credential_store.as_ref(),
            &self.remote_ai,
            &s,
        )
    }

    /// Build a [`ReadSourceProvider`] for past-meeting recall and optional context folder.
    #[must_use]
    pub fn build_meeting_read_sources(
        &self,
        current_meeting_id: &str,
    ) -> Arc<dyn ReadSourceProvider> {
        let s = self.core_settings_snapshot();
        let recall = s
            .meetings
            .meeting_past_recall_enabled
            .then(|| Arc::new(MeetingRecallService::new(Arc::clone(&self.meetings.repo))));
        let knowledge = Some(s.meetings.meeting_context_folder_path.trim())
            .filter(|path| s.meetings.meeting_context_folder_enabled && !path.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .map(KnowledgeFolderIndex::new);
        Arc::new(CombinedReadSources::new(
            current_meeting_id,
            recall,
            knowledge,
        ))
    }

    /// Build a [`NativeAgentCore`] factory wired to `self.llm_client`, live settings, and OS keyring credentials.
    #[must_use]
    pub fn build_meeting_core_factory(&self) -> Option<AgentCoreFactory> {
        Some(crate::meeting_runtime::note_taker_factory(
            Arc::clone(self.llm_client.as_ref()?),
            Arc::clone(&self.credential_store),
            Arc::clone(&self.settings),
            Arc::clone(&self.installed_agent_runner),
            Arc::clone(&self.remote_ai),
        ))
    }

    /// Build all intelligence hooks injected into `ow_meeting::web::routes::DashboardState`.
    #[must_use]
    pub fn build_dashboard_intelligence_wiring(&self) -> DashboardIntelligenceWiring {
        let insights_destination = Some(self.configured_meeting_insights_destination());
        let fast_judge = self.build_local_fast_judge();
        let read_sources = Some(self.build_meeting_read_sources(""));
        // Desktop dashboard requests resolve their writer after the meeting and destination are known.
        let report_runner = None;
        let rerun_core_factory: Option<RerunCoreFactory> =
            self.build_meeting_core_factory().map(|f| {
                let wrapped: RerunCoreFactory = Arc::new(move |dest| f(dest).ok());
                wrapped
            });
        DashboardIntelligenceWiring {
            insights_destination,
            fast_judge,
            report_runner,
            rerun_core_factory,
            read_sources,
        }
    }

    pub(crate) fn report_runner(
        &self,
        dest: &ConsentDestination,
    ) -> ControllerResult<CustomReportRunner> {
        match dest.kind.as_str() {
            "external_mcp" => {
                let bus = self.event_bus().clone();
                let emitter = self.event_emitter.clone();
                Ok(CustomReportRunner::external(move |event| {
                    emitter.emit(
                        "openwhisper://event",
                        bus.publish_app_event(event).to_wire_value(),
                    );
                }))
            }
            "installed_agent" => Ok(CustomReportRunner::installed(
                self.agent_runner(),
                &dest.provider_id,
                &dest.model,
            )),
            REMOTE_HOST => Ok(CustomReportRunner::paired(Arc::new(
                crate::remote_ai::NotesLink::new(&self.remote_ai, dest)?,
            ))),
            "builtin_llm" => {
                let (profile, key) = crate::meeting_runtime::notes_model(
                    dest,
                    &self.core_settings_snapshot(),
                    self.credential_store.as_ref(),
                )?;
                let client = self.llm_client.clone().ok_or_else(|| {
                    ControllerError::InvalidInput(
                        "Configure a meeting model before requesting a report.".into(),
                    )
                })?;
                Ok(CustomReportRunner::new(client, profile, key, &dest.model))
            }
            _ => Err(ControllerError::InvalidInput(
                "No report writer configured.".into(),
            )),
        }
    }

    pub(crate) fn local_report_runner(
        &self,
        id: &str,
        dest: &ConsentDestination,
    ) -> ControllerResult<Arc<CustomReportRunner>> {
        Ok(Arc::new(
            self.report_runner(dest)?
                .with_sources(self.build_meeting_read_sources(id)),
        ))
    }

    /// Generate a custom report for a meeting with fresh desktop consent.
    pub async fn generate_meeting_report(
        &self,
        id: &str,
        prompt: String,
    ) -> ControllerResult<MeetingCustomReport> {
        self.write_meeting_report(id, &prompt, None).await
    }

    pub(crate) async fn write_meeting_report(
        &self,
        id: &str,
        prompt: &str,
        queued: Option<&str>,
    ) -> ControllerResult<MeetingCustomReport> {
        let request = prompt.trim();
        if request.is_empty() || request.chars().count() > MAX_REPORT_REQUEST_CHARS {
            return Err(ControllerError::InvalidInput(
                "Report request must be between 1 and 2000 characters.".into(),
            ));
        }
        let m = self
            .meetings
            .repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting {id} not found")))?;
        let dest = ow_meeting::consent::saved_destination(&self.core_settings_snapshot(), &m)
            .ok_or_else(|| {
                ControllerError::InvalidInput("The meeting's report writer is unavailable.".into())
            })?;
        if dest.requires_external_approval() {
            let decision = self
                .meetings
                .consent
                .request_insights_consent(&InsightsConsentRequest {
                    meeting_id: m.id,
                    meeting_title: m.title,
                    purpose: ConsentPurpose::CustomReport,
                    destination: dest.clone(),
                    from_dashboard: false,
                })
                .await;
            if decision != ConsentDecision::Approved {
                return Err(ControllerError::InvalidInput(
                    "Custom report declined by user.".into(),
                ));
            }
        }
        let runner = self.local_report_runner(id, &dest)?;
        // Consent can take time. A queued request may have been deleted or the
        // meeting may have ended while the approval dialog was open.
        let store = match self
            .meetings
            .engine
            .active_store()
            .filter(|store| store.snapshot().meeting_id == id)
        {
            Some(store) => store,
            None => Arc::new(MeetingStateStore::open_from_db(
                self.meetings.repo.clone(),
                id,
            )?),
        };
        let out = if let Some(report_id) = queued {
            runner.generate_requested(&store, report_id).await?
        } else {
            runner.generate(&store, request).await?
        };
        Ok(MeetingCustomReport {
            status: out.status,
            report_id: out.report_id,
            title: out.title,
            markdown: out.markdown,
        })
    }

    /// Re-run a post-meeting step (`retranscribe`, `insights`, or desktop-only `openai_speakers`).
    pub async fn rerun_meeting_step(
        &self,
        id: &str,
        step: &str,
    ) -> ControllerResult<RerunMeetingStepResult> {
        let m = self
            .meetings
            .repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;
        if self.meetings.refinalize.is_busy(id) {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "This meeting is already being processed.".into(),
                detail: None,
            });
        }
        if self.meetings.engine.active_meeting_id().as_deref() == Some(id) {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "End the active meeting before re-running post-meeting steps.".to_owned(),
                detail: None,
            });
        }
        if self.backup_gate.is_backup_active() {
            return Ok(RerunMeetingStepResult {
                ok: false,
                message: "Cannot re-run meeting steps while a backup is in progress.".to_owned(),
                detail: None,
            });
        }

        let coordinator = &self.meetings.refinalize;
        match step.trim().to_ascii_lowercase().as_str() {
            "openai_speakers" => {
                // `a25-openai-speakers-desktop-only` / `a31-speaker-pass-explicit`:
                // Explicit fresh desktop confirmation required every single time; system audio only.
                let spool_dir = m
                    .spool_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.save_folders().meetings.join(&m.id));
                let _claim = coordinator.claim(id)?;
                let Some(system_audio_path) = ow_meeting::playback::system_audio_track(&spool_dir)
                else {
                    return Ok(RerunMeetingStepResult {
                        ok: false,
                        message:
                            "No system audio recording is available for speaker identification."
                                .into(),
                        detail: self.get_meeting_detail(id)?,
                    });
                };
                let grant = match confirm_desktop_openai_speaker_pass(
                    self.meetings.consent.as_ref(),
                    &m.id,
                    &m.title,
                    &system_audio_path,
                )
                .await
                {
                    Ok(g) => g,
                    Err(err) => {
                        return Ok(RerunMeetingStepResult {
                            ok: false,
                            message: err.to_string(),
                            detail: self.get_meeting_detail(id)?,
                        });
                    }
                };

                let injected_uploader = self
                    .openai_speaker_uploader
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let uploader: Arc<dyn OpenAiSpeakerUploader> = match injected_uploader {
                    Some(u) => u,
                    None => {
                        let Some(api_key) =
                            self.resolve_provider_api_key("openai", Some("OPENAI_API_KEY"))
                        else {
                            return Ok(RerunMeetingStepResult {
                                ok: false,
                                message: "Add an OpenAI API key in Settings -> API Keys first."
                                    .to_owned(),
                                detail: self.get_meeting_detail(id)?,
                            });
                        };
                        Arc::new(ReqwestOpenAiSpeakerUploader::new(api_key))
                    }
                };

                let store =
                    MeetingStateStore::open_from_db(Arc::clone(&self.meetings.repo), &m.id)?;
                match run_explicit_openai_speaker_pass(
                    &grant,
                    &store,
                    &system_audio_path,
                    uploader.as_ref(),
                )
                .await
                {
                    Ok(outcome) => {
                        self.event_emitter.emit(
                            "meeting:updated",
                            json!({ "meetingId": id, "status": "completed" }),
                        );
                        Ok(RerunMeetingStepResult {
                            ok: true,
                            message: outcome.message,
                            detail: self.get_meeting_detail(id)?,
                        })
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            "retranscribe" => {
                let spool_dir = m
                    .spool_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.save_folders().meetings.join(&m.id));
                let asr = self.saved_meeting_worker();
                let cancel = self.root_speech_cancel.token();
                let repo = Arc::clone(&self.meetings.repo);
                let meeting_id = m.id.clone();
                let worker = coordinator.clone();
                let result = tokio::task::spawn_blocking(move || {
                    worker.rerun_redecode(repo, &meeting_id, &spool_dir, &asr, &cancel)
                })
                .await
                .map_err(|e| {
                    ControllerError::InvalidInput(format!("Meeting worker stopped: {e}"))
                })?;
                match result {
                    Ok(out) => {
                        self.event_emitter.emit(
                            "meeting:updated",
                            json!({ "meetingId": id, "status": "completed" }),
                        );
                        Ok(RerunMeetingStepResult {
                            ok: out.ok,
                            message: out.error.unwrap_or_else(|| {
                                format!("Re-transcribed meeting ({} updates applied).", out.applied)
                            }),
                            detail: self.get_meeting_detail(id)?,
                        })
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            "insights" => {
                let dest =
                    ow_meeting::consent::saved_destination(&self.core_settings_snapshot(), &m)
                        .ok_or_else(|| {
                            ControllerError::InvalidInput(
                                "The meeting's note taker is unavailable.".into(),
                            )
                        })?;
                let Some(factory) = self.build_meeting_core_factory() else {
                    return Ok(RerunMeetingStepResult {
                        ok: false,
                        message: "Configure an AI model provider before re-running insights."
                            .to_owned(),
                        detail: self.get_meeting_detail(id)?,
                    });
                };
                match factory(&dest) {
                    Ok(core) => {
                        let read_sources = self.build_meeting_read_sources(&m.id);
                        match coordinator
                            .rerun_insights(
                                Arc::clone(&self.meetings.repo),
                                &m.id,
                                &dest,
                                self.meetings.consent.as_ref(),
                                false,
                                core,
                                read_sources,
                                false,
                            )
                            .await
                        {
                            Ok(out) => {
                                self.event_emitter.emit(
                                    "meeting:updated",
                                    json!({ "meetingId": id, "status": "completed" }),
                                );
                                Ok(RerunMeetingStepResult {
                                    ok: out.ok,
                                    message: out.error.unwrap_or_else(|| {
                                        format!(
                                            "Re-ran AI insights ({} updates applied).",
                                            out.applied
                                        )
                                    }),
                                    detail: self.get_meeting_detail(id)?,
                                })
                            }
                            Err(err) => Ok(RerunMeetingStepResult {
                                ok: false,
                                message: err.to_string(),
                                detail: self.get_meeting_detail(id)?,
                            }),
                        }
                    }
                    Err(err) => Ok(RerunMeetingStepResult {
                        ok: false,
                        message: err.to_string(),
                        detail: self.get_meeting_detail(id)?,
                    }),
                }
            }
            other => Err(ControllerError::InvalidInput(format!(
                "Unsupported meeting rerun step: {other}"
            ))),
        }
    }

    /// Answer a question against a saved meeting's transcript & notes using
    /// `MeetingRecallService` + strictly local `FastJudge` (with lexical fallback when offline).
    pub async fn ask_meeting_question(
        &self,
        id: &str,
        question: String,
    ) -> ControllerResult<MeetingQuestionAnswer> {
        let q = question.trim().to_owned();
        if q.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Question cannot be empty.".to_owned(),
            ));
        }
        let m = self
            .meetings
            .repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;

        let segments = self.meetings.repo.list_segments(id)?;
        let recall = MeetingRecallService::new(Arc::clone(&self.meetings.repo));
        let local_judge = self
            .core_settings_snapshot()
            .meetings
            .typesafe_semantic_search_enabled
            .then(|| self.build_local_fast_judge())
            .flatten();

        // 1. Try MeetingRecallService semantic/keyword search filtered to this meeting first.
        let mut ranked_excerpts: Vec<(f64, String, String)> = Vec::new();
        if let Ok(sem) = recall.semantic_search(&q, local_judge.clone(), 12).await {
            for (idx, hit) in sem
                .hits
                .into_iter()
                .filter(|h| h.meeting_id == id)
                .enumerate()
            {
                let score = 10.0 - (idx as f64 * 0.5);
                let citation_id = if !hit.item_id.trim().is_empty() {
                    hit.item_id.clone()
                } else {
                    format!("note:{}", hit.meeting_id)
                };
                ranked_excerpts.push((score, citation_id, hit.snippet));
            }
        }

        // 2. Complement with direct segment matching & optional local FastJudge relevance scoring.
        let terms: Vec<String> = q
            .to_ascii_lowercase()
            .split_whitespace()
            .filter(|w| w.len() >= 3)
            .map(ToOwned::to_owned)
            .collect();
        let mut seen_ids: std::collections::HashSet<String> = ranked_excerpts
            .iter()
            .map(|(_, cid, _)| cid.clone())
            .collect();
        for seg in &segments {
            if seen_ids.contains(&seg.id) {
                continue;
            }
            let lower = seg.text.to_ascii_lowercase();
            let lex_hits = terms.iter().filter(|t| lower.contains(t.as_str())).count();
            if lex_hits > 0 {
                let mut score = lex_hits as f64;
                if let Some(ref judge) = local_judge {
                    let rel = judge
                        .noul(
                            &json!({
                                "question": q,
                                "meeting_title": m.title,
                                "segment": seg.text,
                            }),
                            "How relevant is this transcript segment to answering the user's question?",
                            None,
                            Some(4.0),
                            &AiCancelToken::new(),
                        )
                        .await
                        .unwrap_or(0.5);
                    score += rel * 4.0;
                }
                let speaker = seg.speaker_label.as_deref().unwrap_or("Speaker");
                seen_ids.insert(seg.id.clone());
                ranked_excerpts.push((score, seg.id.clone(), format!("[{speaker}] {}", seg.text)));
            }
        }

        ranked_excerpts.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked_excerpts.truncate(5);

        let citations: Vec<String> = ranked_excerpts
            .iter()
            .map(|(_, cid, _)| cid.clone())
            .collect();
        let answer = if ranked_excerpts.is_empty() {
            format!(
                "No direct transcript excerpts in \"{}\" matched \"{q}\".",
                m.title
            )
        } else {
            let excerpts = ranked_excerpts
                .iter()
                .map(|(_, _, line)| format!("- {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!("Relevant excerpts from \"{}\":\n{excerpts}", m.title)
        };
        Ok(MeetingQuestionAnswer { answer, citations })
    }
}
