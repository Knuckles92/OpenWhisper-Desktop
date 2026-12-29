//! API keys.

use super::*;

fn normalize_api_provider(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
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
        "typesafe" => Some("TYPESAFE_API_KEY"),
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
            "typesafe",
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
            .collect()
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
        let cred_name = api_key_credential_name(&normalized);
        self.credential_store.set(service, &cred_name, trimmed)?;
        if normalized == "openai" {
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
        let cred_name = api_key_credential_name(&normalized);
        let _ = self.credential_store.remove(service, &cred_name)?;
        if let Some(env_name) = default_env_var_for_provider(&normalized) {
            let _ = self.credential_store.remove(service, env_name);
        }
        if normalized == "openai" {
            self.refresh_cloud_credentials();
        }
        Ok(ApiKeyMutationResult { ok: true })
    }

    /// Verify a stored API key against its provider endpoint via [`TextLlmClient::verify_key`].
    pub async fn verify_api_key(
        &self,
        provider: &str,
        base_url: Option<String>,
    ) -> ApiKeyVerifyResult {
        let normalized = normalize_api_provider(provider);
        if normalized.is_empty() {
            return ApiKeyVerifyResult {
                valid: false,
                message: "Provider name must not be empty.".to_owned(),
                models_count: None,
            };
        }

        let mut profile = llm_profiles::builtin_profile(&normalized).unwrap_or_else(|| {
            llm_profiles::TextLlmProfile {
                id: normalized.clone(),
                name: provider.trim().to_owned(),
                kind: normalized.clone(),
                base_url: base_url.clone(),
                api_key_env: default_env_var_for_provider(&normalized)
                    .unwrap_or("OPENAI_API_KEY")
                    .to_owned(),
                builtin: false,
                model_metadata: None,
                protocol: llm_profiles::LlmProtocol::Chat,
            }
        });
        if let Some(url) = base_url.filter(|u| !u.trim().is_empty()) {
            profile.base_url = Some(url);
        }

        let api_key = match self.resolve_provider_api_key(&normalized, Some(&profile.api_key_env)) {
            Some(k) => k,
            None if !profile.requires_api_key() => llm_profiles::AUTH_FREE_API_KEY.to_owned(),
            None => {
                return ApiKeyVerifyResult {
                    valid: false,
                    message: format!("No API key stored in OS Credential Manager for {provider}."),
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
