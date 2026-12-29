//! AI cleanup of dictated text, and which model or agent does it.

use super::*;

use crate::adapters::discover_installed_agents_list;
use crate::bootstrap::save_settings_atomic;
use ow_ai::error::CancelToken as AiCancelToken;
use ow_ai::judge::FastJudge;
use ow_core::AppSettings;
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::warn;

pub(crate) enum CleanupJob<'a> {
    Dictation(AiCancelToken),
    Restyle(&'a AppSettings),
    Upload {
        cancel: &'a ow_engine::CancellationToken,
        context: Option<&'a str>,
    },
}

/// Whether AI cleanup is set to a coding agent instead of a model.
pub(crate) fn cleanup_is_an_agent(settings: &AppSettings) -> bool {
    let provider = settings.ai.transcript_cleanup_provider.trim();
    provider.eq_ignore_ascii_case("installed-agent")
        || provider.eq_ignore_ascii_case("installed_agent")
}

/// The coding agent the user allowed to clean up text.
pub(crate) fn approved_cleanup_agent(settings: &AppSettings) -> Option<String> {
    let extra = |key: &str| settings.extra.get(key);
    if extra("cleanup_installed_agent_approved") != Some(&Value::Bool(true)) {
        return None;
    }
    let id = extra("cleanup_installed_agent_id").and_then(Value::as_str);
    Some(id.unwrap_or("claude_code").to_owned())
}

/// The Fast judgments model from Settings, wherever it runs. Meeting features check for
/// themselves whether it may see the meeting.
pub(super) fn build_fast_judge_from(
    llm_client: Option<&Arc<dyn TextLlmClient>>,
    credentials: &dyn CredentialStore,
    remote: &Arc<RemoteAi>,
    s: &AppSettings,
) -> Option<Arc<dyn FastJudge>> {
    if let Some(judge) = crate::remote_ai::judge_for(s, remote) {
        return Some(judge);
    }
    let transport = Arc::new(ow_ai::llm::client::ReqwestLlmTransport::new().ok()?);
    ow_ai::judge::judge_from_settings(s, transport, llm_client.cloned(), &|route| {
        let provider = route.profile.as_ref().map_or(route.id.as_str(), |p| &p.id);
        resolve_provider_api_key_from_store(credentials, provider, Some(&route.credential_env))
    })
}

/// The Fast judgments model from Settings when it runs on this computer, else `None`.
pub(crate) fn build_local_fast_judge_from(
    llm_client: Option<&Arc<dyn TextLlmClient>>,
    credentials: &dyn CredentialStore,
    remote: &Arc<RemoteAi>,
    s: &AppSettings,
) -> Option<Arc<dyn FastJudge>> {
    if !ow_ai::judge::route_is_local(s) {
        return None;
    }
    build_fast_judge_from(llm_client, credentials, remote, s)
}

impl AppController {
    pub(super) fn command_pipeline(&self) -> CommandPipeline {
        CommandPipeline::new(
            self.build_cleanup_client().map(Arc::new),
            Arc::new(PlatformCaretContextPort::new(
                Arc::clone(&self.focus_context),
                self.dictation.context.clone(),
                self.core_settings_snapshot().paste,
            )),
            Arc::new(PlatformClipboardSelectionPort::new(
                Arc::clone(&self.clipboard),
                Arc::clone(&self.synthetic_keys),
                Arc::clone(&self.focus_context),
                self.core_settings_snapshot().paste,
            )),
        )
    }

    /// Schedule only after a successful paste into a field with a known caret.
    pub(super) fn schedule_correction_check(
        &self,
        target: &FocusSnapshot,
        pasted: String,
        before_ai: Option<String>,
    ) {
        if !self
            .core_settings_snapshot()
            .personalize
            .dictionary_learn_enabled
            || pasted.trim().is_empty()
        {
            return;
        }
        let settings = Arc::downgrade(&self.settings);
        let tracker = Arc::downgrade(&self.dictation.corrections);
        let port = Arc::downgrade(&self.focus_context);
        let capture = self.dictation.context.clone();
        let target = identity_only(target.clone());
        let repo = self.personalization.repo.dictionary();
        let emitter = Arc::clone(&self.event_emitter);
        crate::hotkeys_runtime::spawn_async(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(ai_dict::LEARN_DELAY_S)).await;
            let allowed = || {
                let settings = settings.upgrade()?;
                let s = settings.read().ok()?;
                (s.personalize.dictionary_learn_enabled && allows_nearby_text(&target, &s.paste))
                    .then(|| s.paste.clone())
            };
            let (Some(prefs), Some(port), Some(tracker)) =
                (allowed(), port.upgrade(), tracker.upgrade())
            else {
                return;
            };
            let Some(read) = capture.request(port, &target, &prefs, true) else {
                return;
            };
            let Ok(Some(reread)) = tokio::task::spawn_blocking(move || read.finish()).await else {
                return;
            };
            let Some(context) = TextContext::from_snapshot(&reread).filter(|c| c.caret_known)
            else {
                return;
            };
            if allowed().is_none() {
                return;
            }
            let field = [context.before, context.selected, context.after].concat();
            let found = tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .observe(&pasted, &field, before_ai.as_deref());
            if let Some((word, protected)) = found {
                let saved =
                    tokio::task::spawn_blocking(move || repo.learn_spelling(&word, protected))
                        .await;
                if let Ok(Ok(Some(term))) = saved {
                    emitter.emit("toast", json!({"tone":"info", "message":format!("Learned “{}” from your correction.", term.replacement)}));
                }
            }
        });
    }

    pub(crate) fn prepare_personalized_text(
        &self,
        spoken: &str,
        live: Option<LiveSnippets<'_>>,
    ) -> ControllerResult<ai_snippets::PreparedText> {
        let terms = self.dictionary_terms()?;
        let enabled = live.is_some()
            && self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .personalize
                .snippets_enabled;
        let mut clipboard_ids = std::collections::HashSet::new();
        let snippets = if enabled {
            let items = self.personalization.repo.snippets().list(true)?;
            let allowed = self
                .personalization
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            items
                .into_iter()
                .map(|s| {
                    if allowed.get(&s.id) == Some(&s.updated_at.timestamp_millis()) {
                        clipboard_ids.insert(s.id.clone());
                    }
                    CoreSnippetEntry {
                        id: s.id,
                        trigger: s.trigger,
                        text: s.expansion,
                        formatted: s.formatted,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let rules = self
            .personalization
            .repo
            .cleanup_rules()
            .list(true)?
            .into_iter()
            .filter_map(|r| r.pattern.zip(r.replacement));
        let mut prepared = ai_snippets::PreparedText::new(spoken, terms, snippets, rules);
        if let Some(live) = live {
            prepared.bind_variables(
                || {
                    let now = chrono::Local::now();
                    let mut values = HashMap::from([
                        ("date".into(), now.date_naive().to_string()),
                        ("time".into(), now.format("%H:%M").to_string()),
                        ("datetime".into(), now.format("%Y-%m-%d %H:%M").to_string()),
                        ("weekday".into(), now.format("%A").to_string()),
                        (
                            "tomorrow".into(),
                            (now.date_naive() + chrono::Days::new(1)).to_string(),
                        ),
                    ]);
                    if let Some(app) = live.focus.filter(|f| !f.is_self) {
                        let name = app.site_hint.as_deref().unwrap_or(&app.app_name);
                        if !name.is_empty() {
                            values.insert("app_name".into(), name.to_owned());
                        }
                    }
                    values
                },
                clipboard_ids,
                || {
                    if !live.personal_dictation {
                        return None;
                    }
                    self.clipboard.read_text().ok().flatten()
                },
            );
        }
        Ok(prepared)
    }

    /// Build a configured [`TranscriptCleanupClient`] when an LLM client and provider key (or
    /// local server profile) are available; returns `None` to fall back gracefully to local rules.
    pub(super) fn build_cleanup_client(&self) -> Option<TranscriptCleanupClient> {
        self.cleanup_client_from(&self.core_settings_snapshot())
    }

    /// The model `settings` choose for AI cleanup, with its key.
    pub(crate) fn cleanup_client_from(
        &self,
        settings: &AppSettings,
    ) -> Option<TranscriptCleanupClient> {
        let llm = self.llm_client.as_ref()?.clone();
        let provider_id = settings.ai.transcript_cleanup_provider.trim().to_owned();
        if provider_id.is_empty() {
            return None;
        }
        let profile = llm_profiles::get_profile(Some(&provider_id), settings)
            .or_else(|| llm_profiles::builtin_profile(&provider_id))?;

        let api_key = if profile.requires_api_key() {
            self.resolve_provider_api_key(&profile.id, Some(&profile.api_key_env))?
        } else {
            llm_profiles::AUTH_FREE_API_KEY.to_owned()
        };

        let model = if !settings.ai.transcript_cleanup_model.trim().is_empty() {
            settings.ai.transcript_cleanup_model.clone()
        } else {
            llm_profiles::default_model_for_profile(&profile).to_owned()
        };

        Some(TranscriptCleanupClient::new(
            llm,
            profile,
            model,
            api_key,
            settings.ai.transcript_cleanup_reasoning,
        ))
    }

    /// Resolve a provider's API key from the OS credential store first, then environment variables.
    pub(crate) fn resolve_provider_api_key(
        &self,
        provider: &str,
        env_var: Option<&str>,
    ) -> Option<String> {
        resolve_provider_api_key_from_store(self.credential_store.as_ref(), provider, env_var)
    }

    /// What runs the user's installed coding agents.
    pub(crate) fn agent_runner(&self) -> Arc<dyn InstalledAgentRunner> {
        self.installed_agent_runner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Arc::new(CliAgentRunner::new(Arc::new(default_agent_discovery()))))
    }

    pub(crate) fn try_ai_transcript_cleanup(
        &self,
        prepared: &ai_snippets::PreparedText,
        level: CleanupLevel,
        focus: Option<&FocusSnapshot>,
        profile: Option<&CleanupProfile>,
        job: CleanupJob<'_>,
    ) -> Option<ai_snippets::SnippetExpansion> {
        let live_dictation = matches!(job, CleanupJob::Dictation(_));
        let settings = match &job {
            CleanupJob::Restyle(snapshot) => (*snapshot).clone(),
            _ => self.core_settings_snapshot(),
        };
        let (cancel, upload_cancel, context) = match job {
            CleanupJob::Dictation(cancel) => (cancel, None, None),
            CleanupJob::Restyle(_) => (AiCancelToken::new(), None, None),
            CleanupJob::Upload { cancel, context } => {
                (AiCancelToken::new(), Some(cancel.clone()), context)
            }
        };
        if prepared.plan.whole.is_some() {
            return None;
        }
        let mut system_prompt = if let Some(profile) = profile {
            // Learned rules are added below, never for an installed agent (`a04-agent-cleanup-scope`).
            compose_profile_prompt(profile, &[])
        } else {
            ai_prompts::base_prompt(&settings, level.into())
        };

        // Installed CLI agent cleanup path (`a04-agent-cleanup-scope`, `a13-cleanup-agent-apply-and-consent`).
        // MUST branch BEFORE appending focus/caret/selection, DB app_styles, dictionary, or cleanup rules!
        if cleanup_is_an_agent(&settings) {
            if !live_dictation {
                return None;
            }
            let agent_id = approved_cleanup_agent(&settings)?;
            let model = settings.ai.transcript_cleanup_model.clone();
            let plan = prepared.agent_plan();
            if plan.whole.is_some() {
                return None;
            }
            let user_text = plan.text.clone();
            let guard = ai_snippets::prompt_guard(&plan);
            if !guard.is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&guard);
            }
            let runner = self.agent_runner();
            self.emit_overlay(json!({"state":"CleaningUp"}));
            let res = run_future_sync(async move {
                runner
                    .run_pass(PassRequest {
                        agent_id,
                        system_prompt,
                        user_prompt: user_text,
                        model,
                        effort: String::new(),
                        timeout_s: 30.0,
                        cancel,
                        tools: Vec::new(),
                    })
                    .await
            })?;
            return if res.ok {
                prepared.finish(&res.text, Some(&plan))
            } else {
                None
            };
        }

        // Built-in LLM cleanup path: apply per-app writing style guidance (settings + DB app_styles),
        // focus/caret context, and enabled DB cleanup_rules instructions.
        if let Some(f) = focus.filter(|f| settings.paste.app_context_enabled && !f.is_self) {
            let ai_focus = AiFocusSnapshot {
                identity: Some(FocusIdentity {
                    app_id: f.app_id.clone(),
                    app_name: f.app_name.clone(),
                    window_title: (!f.window_title.is_empty()).then_some(f.window_title.clone()),
                    is_self: f.is_self,
                }),
                text_before: f
                    .caret_context
                    .as_ref()
                    .and_then(|c| c.before_caret.clone()),
                text_after: f.caret_context.as_ref().and_then(|c| c.after_caret.clone()),
                selected_text: f.selected_text.clone(),
                is_password_field: f
                    .caret_context
                    .as_ref()
                    .is_some_and(|c| c.is_password_field),
                is_excluded_app: !allows_nearby_text(f, &settings.paste),
            };

            // 1. Check persisted DB `app_styles` first (unifies Personalize CRUD with live cleanup).
            // A profile sets the format itself, so no app style is added to it.
            let mut db_style_applied =
                profile.is_some() || !settings.personalize.app_styles_enabled;
            if !db_style_applied
                && let Ok(db_styles) = self.personalization.repo.app_styles().list(true)
            {
                let app_name_l = f.app_name.to_ascii_lowercase();
                let app_id_l = f.app_id.to_ascii_lowercase();
                let title_l = f.window_title.to_ascii_lowercase();
                if let Some(matched) = db_styles.into_iter().find(|rule| {
                    let pat = rule.app_pattern.trim().to_ascii_lowercase();
                    !pat.is_empty()
                        && (app_name_l.contains(&pat)
                            || app_id_l.contains(&pat)
                            || title_l.contains(&pat))
                }) {
                    let mut block = format!(
                        "Writing style for {} ({}, tone: {}):",
                        matched.app_pattern, matched.category, matched.tone
                    );
                    if let Some(instr) = matched
                        .custom_prompt
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        block.push(' ');
                        block.push_str(instr);
                    }
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(&block);
                    db_style_applied = true;
                }
            }

            if !db_style_applied {
                let style = ai_styles::style_for(Some(&ai_focus), &settings);
                let guidance = ai_styles::prompt_block(style.as_ref());
                if !guidance.trim().is_empty() {
                    system_prompt.push_str("\n\n");
                    system_prompt.push_str(&guidance);
                }
            }

            let focus_ctx = if allows_nearby_text(f, &settings.paste) {
                ow_platform::focus::prompt_block_for_snapshot(Some(f))
            } else {
                String::new()
            };
            if !focus_ctx.trim().is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&focus_ctx);
            }
        }

        for instructions in [
            ai_dict::prompt_block(&prepared.terms),
            ai_snippets::prompt_guard(&prepared.plan),
        ] {
            if !instructions.is_empty() {
                system_prompt.push_str("\n\n");
                system_prompt.push_str(&instructions);
            }
        }

        // Append enabled DB `cleanup_rules` instructions to the built-in LLM system prompt.
        if profile.is_none_or(|p| p.use_learned_rules)
            && let Ok(db_rules) = self.personalization.repo.cleanup_rules().list(true)
        {
            let instructions: Vec<String> = db_rules
                .into_iter()
                .filter_map(|r| {
                    let instr = r.instruction?.trim().to_owned();
                    (!instr.is_empty()).then(|| format!("- {}: {}", r.name, instr))
                })
                .collect();
            if !instructions.is_empty() {
                system_prompt.push_str("\n\nAdditional cleanup rules:\n");
                system_prompt.push_str(&instructions.join("\n"));
                if profile.is_some() {
                    system_prompt.push_str(
                        "\nIf a rule conflicts with the formatting instructions, follow the \
                         formatting instructions.",
                    );
                }
            }
        }

        if let Some(context) = context {
            system_prompt = ow_engine::batch::compose_batch_cleanup_prompt(&system_prompt, context);
        }
        let cleaner = self.cleanup_client_from(&settings)?;
        if live_dictation {
            self.emit_overlay(json!({"state":"CleaningUp"}));
        }
        let text_owned = prepared.plan.text.clone();
        let res = run_future_sync(async move {
            let timeout = upload_cancel.as_ref().map(|_| 120.);
            let cleanup = cleaner.cleanup(&text_owned, &system_prompt, timeout, None, &cancel);
            if let Some(token) = upload_cancel {
                tokio::select! {
                    response = cleanup => Some(response),
                    () = async {
                        while !token.is_canceled() {
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    } => { cancel.cancel(); None }
                }
            } else {
                Some(cleanup.await)
            }
        })??;
        if let Some(err) = res.error {
            warn!("AI transcript cleanup failed (falling back to local text): {err}");
            return None;
        }
        prepared.finish(&res.text, None)
    }

    pub(super) fn run_command_mode_rewrite(
        &self,
        spoken_instruction: &str,
        cancel: AiCancelToken,
    ) -> Result<String, String> {
        let pipeline = self.command_pipeline();
        let settings = self.command_settings();
        let instruction_owned = spoken_instruction.to_owned();

        let res = run_future_sync(async move {
            pipeline
                .run_command_mode(&instruction_owned, &settings, &cancel)
                .await
        })
        .ok_or_else(|| "Async runtime unavailable for Command Mode.".to_owned())?;

        res.map(|r| r.text).map_err(|err| err.to_string())
    }

    #[must_use]
    pub fn list_installed_agents(&self) -> Vec<InstalledAgentInfo> {
        discover_installed_agents_list()
    }

    /// Staged cleanup runner apply with explicit named-destination consent for installed agents
    /// (`a13-cleanup-agent-apply-and-consent`).
    pub fn apply_cleanup_runner(
        &self,
        provider: String,
        model: String,
        agent_id: Option<String>,
        consent_approved: bool,
    ) -> ControllerResult<ApplyCleanupRunnerResult> {
        let prov_norm = provider.trim().to_ascii_lowercase();
        let is_agent = prov_norm == "installed-agent"
            || prov_norm == "installed_agent"
            || agent_id.as_deref().is_some_and(|a| !a.trim().is_empty());

        let dest_label = if is_agent {
            let aid = agent_id
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .unwrap_or("installed-agent");
            let label = ow_ai::agents::AGENT_SPECS
                .iter()
                .find(|s| s.id == aid)
                .map(|s| s.name)
                .unwrap_or(aid);
            if model.trim().is_empty() {
                format!("{label} CLI")
            } else {
                format!("{label} ({})", model.trim())
            }
        } else if model.trim().is_empty() {
            provider.clone()
        } else {
            format!("{provider} ({})", model.trim())
        };

        if is_agent && !consent_approved {
            return Ok(ApplyCleanupRunnerResult {
                applied: false,
                requires_consent: true,
                destination_label: dest_label,
                settings: self.get_settings(),
            });
        }

        let updated = {
            let mut s = self
                .settings
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s.ai.transcript_cleanup_provider = provider.trim().to_owned();
            s.ai.transcript_cleanup_model = model.trim().to_owned();
            if is_agent {
                if let Some(aid) = agent_id.filter(|a| !a.trim().is_empty()) {
                    s.extra
                        .insert("cleanup_installed_agent_id".to_owned(), Value::String(aid));
                    s.extra.insert(
                        "cleanup_installed_agent_approved".to_owned(),
                        Value::Bool(true),
                    );
                }
            } else {
                // Applying a built-in API / local model clears installed-agent approval.
                s.extra.remove("cleanup_installed_agent_id");
                s.extra.insert(
                    "cleanup_installed_agent_approved".to_owned(),
                    Value::Bool(false),
                );
            }
            if self.persist_settings {
                save_settings_atomic(&self.paths.settings_file(), &s)?;
            }
            self.ui_settings(&s)
        };

        self.event_emitter.emit(
            "openwhisper://settings-updated",
            serde_json::to_value(&updated).unwrap_or(Value::Null),
        );
        Ok(ApplyCleanupRunnerResult {
            applied: true,
            requires_consent: false,
            destination_label: dest_label,
            settings: updated,
        })
    }
}
