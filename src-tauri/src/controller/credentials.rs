//! API keys.

use super::*;

fn normalize_api_provider(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

pub(super) fn is_speech_credential(provider: &str) -> bool {
    provider.starts_with(ow_core::speech_endpoints::SERVER_KEY_PREFIX)
        || matches!(
            provider,
            "openai" | "groq" | "assemblyai" | "cohere" | "google"
        )
}

pub(crate) fn speech_environment_key(name: &str) -> Option<String> {
    std::env::var(ow_core::speech_endpoints::server_environment_name(name)?)
        .ok()
        .filter(|key| !key.trim().is_empty())
}

fn api_key_credential_name(provider: &str) -> String {
    format!("api_key_{provider}")
}

fn default_env_var_for_provider(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some("OPENAI_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "google" => Some("GEMINI_API_KEY"),
        "groq" => Some("GROQ_API_KEY"),
        "assemblyai" => Some("ASSEMBLYAI_API_KEY"),
        "cohere" => Some("COHERE_API_KEY"),
        "typesafe" => Some("TYPESAFE_API_KEY"),
        "opencode_go" => Some("OPENCODE_GO_API_KEY"),
        "opencode_zen" => Some("OPENCODE_ZEN_API_KEY"),
        _ => None,
    }
}

pub(crate) fn resolve_provider_api_key_from_store(
    store: &dyn CredentialStore,
    provider: &str,
    env_var: Option<&str>,
) -> Option<String> {
    let normalized = normalize_api_provider(provider);
    let service = AppIdentity::openwhisper().credential_service;
    let cred_name = api_key_credential_name(&normalized);
    if let Ok(Some(val)) = store.get(service, &cred_name)
        && !val.trim().is_empty()
    {
        return Some(val);
    }
    if let Some(env_name) = env_var.or_else(|| default_env_var_for_provider(&normalized)) {
        if let Ok(Some(val)) = store.get(service, env_name)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
        if let Ok(val) = std::env::var(env_name)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
    }
    None
}

impl AppController {
    /// Report configured status (without exposing secret values) for all supported AI providers.
    #[must_use]
    pub fn list_api_key_status(&self) -> Vec<ApiKeyStatus> {
        let service = AppIdentity::openwhisper().credential_service;
        let providers = [
            "openai",
            "openrouter",
            "anthropic",
            "google",
            "groq",
            "assemblyai",
            "cohere",
            "typesafe",
            "opencode_go",
            "opencode_zen",
        ];
        providers
            .iter()
            .map(|&provider| {
                let cred_name = api_key_credential_name(provider);
                let env_name = default_env_var_for_provider(provider);
                let in_keyring = self
                    .credential_store
                    .has(service, &cred_name)
                    .unwrap_or(false)
                    || env_name
                        .is_some_and(|e| self.credential_store.has(service, e).unwrap_or(false));
                if in_keyring {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: true,
                        source: "keyring".to_owned(),
                    }
                } else if env_name
                    .and_then(|e| std::env::var(e).ok())
                    .is_some_and(|v| !v.trim().is_empty())
                {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: true,
                        source: "env".to_owned(),
                    }
                } else {
                    ApiKeyStatus {
                        provider: provider.to_owned(),
                        configured: false,
                        source: "none".to_owned(),
                    }
                }
            })
            .chain(self.text_key_status())
            .chain(self.speech_key_status())
            .collect()
    }

    pub(super) fn speech_key_status(&self) -> Vec<ApiKeyStatus> {
        let service = AppIdentity::openwhisper().credential_service;
        ow_core::speech_endpoints::keyed_servers(&self.core_settings_snapshot().speech)
            .into_iter()
            .map(|(provider, ep)| {
                let source = if self
                    .credential_store
                    .has(service, &provider)
                    .unwrap_or(false)
                {
                    "keyring"
                } else if speech_environment_key(&ep.api_key_env).is_some() {
                    "env"
                } else {
                    "none"
                };
                ApiKeyStatus {
                    provider,
                    configured: source != "none",
                    source: source.into(),
                }
            })
            .collect()
    }

    pub(super) fn saved_speech_server(
        &self,
        provider: &str,
    ) -> ControllerResult<ow_core::speech_endpoints::SpeechEndpoint> {
        ow_core::speech_endpoints::keyed_servers(&self.core_settings_snapshot().speech)
            .into_iter()
            .find_map(|(account, ep)| (account == provider).then_some(ep))
            .ok_or_else(|| {
                ControllerError::InvalidInput(
                    "The speech server settings changed. Reopen API keys.".into(),
                )
            })
    }

    pub(super) fn credential_account(&self, provider: &str) -> ControllerResult<String> {
        if provider.starts_with(ow_core::speech_endpoints::SERVER_KEY_PREFIX) {
            self.saved_speech_server(provider)?;
            return Ok(provider.into());
        }
        Ok(self
            .text_credential_account(provider)?
            .unwrap_or_else(|| api_key_credential_name(provider)))
    }

    fn refresh_cloud_credentials(&self) {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let settings = self.core_settings_snapshot();
        if settings.speech.selected_model == "api" {
            self.sync_speech_route_from_settings(&settings);
            self.event_emitter
                .emit("speech:status", json!(self.get_runtime_status()));
        }
    }

    /// Store an API key in the OS credential store (never written to `openwhisper_settings.json`).
    pub fn set_api_key(
        &self,
        provider: &str,
        api_key: &str,
    ) -> ControllerResult<ApiKeyMutationResult> {
        let normalized = normalize_api_provider(provider);
        let trimmed = api_key.trim();
        if normalized.is_empty() || trimmed.is_empty() {
            return Ok(ApiKeyMutationResult { ok: false });
        }
        let service = AppIdentity::openwhisper().credential_service;
        let cred_name = self.credential_account(&normalized)?;
        self.credential_store.set(service, &cred_name, trimmed)?;
        if is_speech_credential(&normalized) {
            self.refresh_cloud_credentials();
        }
        Ok(ApiKeyMutationResult { ok: true })
    }

    /// Remove a stored API key from the OS credential store.
    pub fn delete_api_key(&self, provider: &str) -> ControllerResult<ApiKeyMutationResult> {
        let normalized = normalize_api_provider(provider);
        if normalized.is_empty() {
            return Ok(ApiKeyMutationResult { ok: false });
        }
        let service = AppIdentity::openwhisper().credential_service;
        let cred_name = self.credential_account(&normalized)?;
        let _ = self.credential_store.remove(service, &cred_name)?;
        if let Some(env_name) = default_env_var_for_provider(&normalized) {
            let _ = self.credential_store.remove(service, env_name);
        }
        if is_speech_credential(&normalized) {
            self.refresh_cloud_credentials();
        }
        Ok(ApiKeyMutationResult { ok: true })
    }

    pub fn cleanup_providers(&self) -> BTreeMap<String, String> {
        let settings = self.core_settings_snapshot();
        llm_profiles::list_profiles(&settings)
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect()
    }

    /// Only saved providers can supply the destination for a credentialed request.
    pub async fn cleanup_models(
        &self,
        provider: &str,
        sort: &str,
    ) -> ControllerResult<Vec<String>> {
        let settings = self.core_settings_snapshot();
        let profile = llm_profiles::get_profile(Some(provider), &settings)
            .ok_or_else(|| ControllerError::InvalidInput("Choose a saved endpoint.".into()))?;
        let llm = self.llm_client.as_ref().ok_or_else(|| {
            ControllerError::InvalidInput("The text model client is unavailable.".into())
        })?;
        let llm =
            crate::remote_ai::cleanup_llm(Arc::clone(llm), &profile, &settings, &self.remote_ai)
                .ok_or_else(|| {
                    ControllerError::InvalidInput("Pair with a computer first.".into())
                })?;
        let key = if profile.requires_api_key() {
            crate::text_endpoints::resolve_text_key(self.credential_store.as_ref(), &profile)
                .ok_or_else(|| {
                    ControllerError::InvalidInput(format!(
                        "Add an API key for {} first.",
                        profile.name
                    ))
                })?
        } else {
            llm_profiles::AUTH_FREE_API_KEY.to_owned()
        };
        llm.list_models(&profile, &key, Some(sort), &AiCancelToken::new())
            .await
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))
    }

    pub fn fast_judge_options(&self) -> ow_ai::judge::JudgeOptions {
        ow_ai::judge::judge_options(self.core_settings_snapshot())
    }

    pub async fn verify_fast_judge(
        &self,
        expected: ow_ai::judge::JudgeDestination,
    ) -> Result<ow_ai::judge::JudgeVerifyResult, String> {
        let mut settings = self.core_settings_snapshot();
        let route = ow_ai::judge::route_from_settings(&settings);
        if ow_ai::judge::JudgeDestination::from(&route) != expected {
            return Err("The judge changed. Check the destination and try again.".into());
        }
        settings.meetings.typesafe_enabled = true;
        let paired = crate::remote_ai::judge_for(&settings, &self.remote_ai);
        let key = if route.credential_env.is_empty() {
            None
        } else if let Some(profile) = &route.profile {
            crate::text_endpoints::resolve_text_key(self.credential_store.as_ref(), profile)
        } else {
            self.resolve_provider_api_key(&route.id, Some(&route.credential_env))
        };
        let transport =
            ow_ai::llm::client::ReqwestLlmTransport::new().map_err(|err| err.to_string())?;
        Ok(ow_ai::judge::verify_route(
            &route,
            Arc::new(transport),
            self.llm_client.clone(),
            paired,
            key,
        )
        .await)
    }

    pub(super) async fn verify_speech_key(&self, provider: &str) -> ApiKeyVerifyResult {
        use ow_engine::cloud::{
            ReqwestCloudTransport, list_server_models, verify_hosted_speech_key,
        };
        let unavailable = |message: String| ApiKeyVerifyResult {
            valid: false,
            message,
            models_count: None,
        };
        let ep = if matches!(provider, "assemblyai" | "cohere") {
            ow_core::speech_endpoints::configured_endpoint(provider, &Value::Null)
        } else {
            match self.saved_speech_server(provider) {
                Ok(ep) => ep,
                Err(err) => return unavailable(err.to_string()),
            }
        };
        // Only the validated, saved server may receive this credential. Never
        // follow a caller-supplied URL or substitute a text provider.
        let Some(key) = self.speech_credential(&ep) else {
            return unavailable("Save a speech API key first.".into());
        };
        let result = tokio::task::spawn_blocking(move || {
            let transport = ReqwestCloudTransport::new().map_err(|err| err.to_string())?;
            if ep.configurable {
                list_server_models(&ep, Some(&key), &transport).map(|models| Some(models.len()))
            } else {
                verify_hosted_speech_key(&ep.id, &key, &transport).map(|()| None)
            }
        })
        .await;
        match result {
            Ok(Ok(Some(0))) => unavailable(
                "No speech models were listed. Check this key by transcribing audio.".into(),
            ),
            Ok(Ok(models_count)) => ApiKeyVerifyResult {
                valid: true,
                message: if models_count.is_some() {
                    "The speech server accepted the model list request.".into()
                } else {
                    "The speech service accepted the key.".into()
                },
                models_count,
            },
            Ok(Err(err)) => unavailable(err),
            Err(_) => unavailable("Could not check the speech server.".into()),
        }
    }

    /// Verify a stored API key against its provider endpoint.
    pub async fn verify_api_key(
        &self,
        provider: &str,
        base_url: Option<String>,
    ) -> ApiKeyVerifyResult {
        let normalized = normalize_api_provider(provider);
        if normalized.starts_with(ow_core::speech_endpoints::SERVER_KEY_PREFIX)
            || matches!(normalized.as_str(), "assemblyai" | "cohere")
        {
            return self.verify_speech_key(&normalized).await;
        }
        if normalized.is_empty() {
            return ApiKeyVerifyResult {
                valid: false,
                message: "Provider name must not be empty.".to_owned(),
                models_count: None,
            };
        }

        let profile = if normalized == "typesafe" {
            llm_profiles::TextLlmProfile {
                id: normalized.clone(),
                name: "TypeSafe".into(),
                kind: normalized.clone(),
                base_url: Some("https://api.typesafe.ai/v1".into()),
                api_key_env: ow_ai::judge::TYPESAFE_CREDENTIAL_ENV.into(),
                builtin: true,
                model_metadata: None,
                protocol: llm_profiles::LlmProtocol::Chat,
            }
        } else if let Some(profile) =
            llm_profiles::get_profile(Some(&normalized), &self.core_settings_snapshot())
        {
            profile
        } else {
            return ApiKeyVerifyResult {
                valid: false,
                message: "Choose a saved endpoint.".into(),
                models_count: None,
            };
        };
        if let Some(url) = base_url.filter(|u| !u.trim().is_empty())
            && url.trim().trim_end_matches('/')
                != profile.effective_base_url().trim_end_matches('/')
        {
            return ApiKeyVerifyResult {
                valid: false,
                message: "The saved endpoint changed. Check the destination and try again.".into(),
                models_count: None,
            };
        }

        let api_key =
            match crate::text_endpoints::resolve_text_key(self.credential_store.as_ref(), &profile)
            {
                Some(k) => k,
                None if !profile.requires_api_key() => llm_profiles::AUTH_FREE_API_KEY.to_owned(),
                None => {
                    return ApiKeyVerifyResult {
                        valid: false,
                        message: format!(
                            "No API key stored in OS Credential Manager for {provider}."
                        ),
                        models_count: None,
                    };
                }
            };

        let Some(ref llm) = self.llm_client else {
            return ApiKeyVerifyResult {
                valid: false,
                message: "HTTP LLM client is unavailable.".to_owned(),
                models_count: None,
            };
        };

        let cancel = AiCancelToken::new();
        let check = llm.verify_key(&profile, &api_key, &cancel).await;
        if !check.ok {
            return ApiKeyVerifyResult {
                valid: false,
                message: check.detail,
                models_count: None,
            };
        }
        let models_count = llm
            .list_models(&profile, &api_key, None, &cancel)
            .await
            .ok()
            .map(|m| m.len());
        ApiKeyVerifyResult {
            valid: true,
            message: check.detail,
            models_count,
        }
    }
}
