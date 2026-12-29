//! Editable text servers shared by Cleanup and Insights.
use std::collections::{BTreeMap, HashSet};

use futures_util::future::join_all;
use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::TextLlmClient;
use super::profiles::{self, LOCAL_SERVERS, LlmProtocol, TextLlmProfile};
use crate::error::{AiError, AiResult, CancelToken};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct TextEndpointEdit {
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub api_key_env: String,
    pub protocol: LlmProtocol,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct TextEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key_env: String,
    pub protocol: LlmProtocol,
    pub builtin: bool,
    pub in_use: bool,
}

fn in_use(settings: &AppSettings, id: &str) -> bool {
    [
        &settings.ai.transcript_cleanup_provider,
        &settings.meetings.meeting_llm_provider,
    ]
    .iter()
    .any(|provider| provider.trim() == id)
}

fn describe(profile: TextLlmProfile, settings: &AppSettings) -> TextEndpoint {
    TextEndpoint {
        in_use: in_use(settings, &profile.id),
        base_url: profile.effective_base_url().to_owned(),
        id: profile.id,
        name: profile.name,
        api_key_env: profile.api_key_env,
        protocol: profile.protocol,
        builtin: profile.builtin,
    }
}

#[must_use]
pub fn editable(profile: &TextLlmProfile) -> bool {
    profiles::is_local_server_id(&profile.id) || profile.id.starts_with("custom_")
}

#[must_use]
pub fn list(settings: &AppSettings) -> Vec<TextEndpoint> {
    profiles::list_profiles(settings)
        .into_iter()
        .filter(editable)
        .map(|profile| describe(profile, settings))
        .collect()
}

/// The same key label on two endpoints must never share a system credential.
/// Keep the account name short, even for a long deployment path.
#[must_use]
pub fn credential_account(profile: &TextLlmProfile) -> String {
    let scope = serde_json::json!([
        profile.id,
        profile.effective_base_url(),
        profile.api_key_env,
        profile.protocol
    ]);
    format!(
        "text_endpoint_{}",
        ow_core::identity::sha256_hex(scope.to_string().as_bytes())
    )
}

/// Validate a saved, possibly imported connection without ever resolving the
/// provider to a different live endpoint. Built-in cloud servers are immutable.
#[must_use]
pub fn saved_connection(id: &str, raw: &Value) -> Option<profiles::TextLlmSnapshot> {
    let snapshot = profiles::TextLlmSnapshot::from_json(raw).ok()??;
    if snapshot.profile_id != id
        || !matches!(
            snapshot.protocol,
            LlmProtocol::Chat | LlmProtocol::Responses
        )
    {
        return None;
    }
    if profiles::is_local_server_id(id) {
        if snapshot.kind != id || snapshot.protocol != LlmProtocol::Chat {
            return None;
        }
    } else if !id.starts_with("custom_") || snapshot.kind != "custom" {
        return None;
    }
    profiles::normalize_profile_url(snapshot.base_url.as_deref()?).ok()?;
    Some(snapshot)
}

pub fn save(settings: &mut AppSettings, edit: &TextEndpointEdit) -> AiResult<TextEndpoint> {
    if edit.base_url.contains('#') {
        return Err(AiError::Validation(
            "Remove the fragment from the server URL.".into(),
        ));
    }
    // Validate the address before storing it, including custom (non-preset) servers.
    profiles::normalize_local_server_url(&edit.base_url)?;
    if let Some(id) = edit.id.as_deref() {
        let profile = profiles::get_profile(Some(id), settings)
            .filter(editable)
            .ok_or_else(|| AiError::Validation("Choose an existing editable endpoint.".into()))?;
        if profile.builtin {
            if edit.protocol != profile.protocol || edit.name != profile.name {
                return Err(AiError::Validation(
                    "A preset's name and protocol are fixed.".into(),
                ));
            }
            profiles::save_local_server(settings, id, &edit.base_url, &edit.api_key_env)?;
            return profiles::get_profile(Some(id), settings)
                .map(|profile| describe(profile, settings))
                .ok_or_else(|| AiError::Validation("Failed to update the local server.".into()));
        }
    }
    let profile = profiles::upsert_custom_profile(
        settings,
        &edit.name,
        &edit.base_url,
        &edit.api_key_env,
        edit.id.as_deref(),
        Some(edit.protocol),
    )?;
    Ok(describe(profile, settings))
}

pub fn delete(settings: &mut AppSettings, id: &str) -> AiResult<bool> {
    if in_use(settings, id) {
        return Err(AiError::Validation(
            "Choose another Cleanup or Insights model before deleting this endpoint.".into(),
        ));
    }
    profiles::remove_custom_profile(settings, id)
}

/// User-triggered, unauthenticated discovery. Only saved loopback presets and their
/// defaults are candidates. Prefer the configured address if both answer.
pub async fn detect(
    settings: &AppSettings,
    client: &dyn TextLlmClient,
    cancel: &CancelToken,
) -> BTreeMap<String, String> {
    let mut seen = HashSet::new();
    let probes = list(settings)
        .into_iter()
        .filter(|endpoint| endpoint.builtin)
        .map(|endpoint| endpoint.base_url)
        .chain(LOCAL_SERVERS.iter().map(|p| p.default_url.to_owned()))
        .filter(|url| {
            profiles::is_loopback_url(Some(url))
                && profiles::normalize_local_server_url(url).is_ok()
                && seen.insert(url.clone())
        })
        .map(|url| async move {
            let kind = client.identify_local_server(&url, cancel).await?;
            Some((kind, url))
        });
    let mut found = BTreeMap::new();
    for (kind, url) in join_all(probes).await.into_iter().flatten() {
        if profiles::is_local_server_id(&kind) {
            found.entry(kind).or_insert(url);
        }
    }
    found
}
