//! Desktop settings and credential store bridge for editable text servers.
use std::collections::BTreeMap;

use ow_ai::llm::endpoints::{self, TextEndpoint, TextEndpointEdit};
use ow_ai::llm::profiles::{self, TextLlmProfile};
use ow_core::AppIdentity;
use ow_platform::credentials::CredentialStore;

use crate::controller::{
    ApiKeyStatus, AppController, ControllerError, ControllerResult,
    resolve_provider_api_key_from_store,
};

fn invalid(error: impl std::fmt::Display) -> ControllerError {
    ControllerError::InvalidInput(error.to_string())
}

pub(crate) fn validate_model(
    settings: &ow_core::AppSettings,
    provider: &str,
    model: &str,
) -> ControllerResult<()> {
    let settings = serde_json::to_value(settings).map_err(invalid)?;
    let profile = profiles::get_profile(Some(provider), &settings)
        .ok_or_else(|| invalid("Choose a saved text model provider."))?;
    ow_ai::llm::model_spec(&profile, model).map_err(invalid)?;
    Ok(())
}

impl AppController {
    pub fn list_text_endpoints(&self) -> Vec<TextEndpoint> {
        endpoints::list(&self.settings_json())
    }

    pub fn save_text_endpoint(&self, edit: TextEndpointEdit) -> ControllerResult<TextEndpoint> {
        let mut saved = None;
        self.commit_core_settings(|current| {
            let mut settings = serde_json::to_value(current).map_err(invalid)?;
            let endpoint = endpoints::save(&mut settings, &edit).map_err(invalid)?;
            let mut next = current.clone();
            if endpoint.builtin {
                for suffix in ["base_url", "api_key_env"] {
                    let key = format!("{}_{suffix}", endpoint.id);
                    next.extra.insert(key.clone(), settings[&key].take());
                }
            } else {
                next.ai.text_llm_profiles =
                    serde_json::from_value(settings["text_llm_profiles"].take())
                        .map_err(invalid)?;
            }
            saved = Some(endpoint);
            Ok(next)
        })?;
        saved.ok_or_else(|| invalid("Failed to save this endpoint."))
    }

    pub fn delete_text_endpoint(&self, id: &str) -> ControllerResult<bool> {
        let mut removed = false;
        self.commit_core_settings(|current| {
            let mut settings = serde_json::to_value(current).map_err(invalid)?;
            removed = endpoints::delete(&mut settings, id).map_err(invalid)?;
            let mut next = current.clone();
            if removed {
                next.ai.text_llm_profiles =
                    serde_json::from_value(settings["text_llm_profiles"].take())
                        .map_err(invalid)?;
            }
            Ok(next)
        })?;
        Ok(removed)
    }

    pub async fn detect_local_text_servers(&self) -> ControllerResult<BTreeMap<String, String>> {
        let client = self
            .llm_client
            .as_deref()
            .ok_or_else(|| invalid("The text model client is unavailable."))?;
        Ok(endpoints::detect(&self.settings_json(), client, &ow_ai::CancelToken::new()).await)
    }

    pub(crate) fn text_credential_account(&self, id: &str) -> ControllerResult<Option<String>> {
        if !id.starts_with("custom_") && !profiles::is_local_server_id(id) {
            return Ok(None);
        }
        let profile = profiles::get_profile(Some(id), &self.settings_json())
            .filter(TextLlmProfile::requires_api_key)
            .ok_or_else(|| invalid("Choose a saved endpoint with an API key variable."))?;
        Ok(Some(endpoints::credential_account(&profile)))
    }

    pub(crate) fn text_key_status(&self) -> Vec<ApiKeyStatus> {
        let service = AppIdentity::openwhisper().credential_service;
        profiles::list_profiles(&self.settings_json())
            .into_iter()
            .filter(endpoints::editable)
            .filter(TextLlmProfile::requires_api_key)
            .map(|profile| {
                let account = endpoints::credential_account(&profile);
                let source = if self
                    .credential_store
                    .has(service, &account)
                    .unwrap_or(false)
                {
                    "keyring"
                } else if environment_key(&profile).is_some() {
                    "env"
                } else {
                    "none"
                };
                ApiKeyStatus {
                    provider: profile.id,
                    configured: source != "none",
                    source: source.into(),
                }
            })
            .collect()
    }
}

fn environment_key(profile: &TextLlmProfile) -> Option<String> {
    let name = profile.api_key_env.as_str();
    if name.is_empty()
        || name.starts_with("OPENWHISPER_")
        || matches!(
            name,
            "ASSEMBLYAI_API_KEY" | "COHERE_API_KEY" | "TYPESAFE_API_KEY" | "HF_TOKEN"
        )
        || profiles::builtin_profiles()
            .iter()
            .any(|p| p.api_key_env == name)
    {
        return None;
    }
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

pub(crate) fn resolve_text_key(
    store: &dyn CredentialStore,
    profile: &TextLlmProfile,
) -> Option<String> {
    if !endpoints::editable(profile) {
        return resolve_provider_api_key_from_store(store, &profile.id, Some(&profile.api_key_env));
    }
    stored_text_key(store, profile).or_else(|| environment_key(profile))
}

/// Historical connections may use a key saved for that exact destination.
/// Only a matching current profile can opt in to reading a process variable.
pub(crate) fn stored_text_key(
    store: &dyn CredentialStore,
    profile: &TextLlmProfile,
) -> Option<String> {
    if !profile.requires_api_key() {
        return None;
    }
    let service = AppIdentity::openwhisper().credential_service;
    store
        .get(service, &endpoints::credential_account(profile))
        .ok()
        .flatten()
        .filter(|value| !value.trim().is_empty())
}
