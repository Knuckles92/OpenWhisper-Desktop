//! Hugging Face model access consent policy, download error classification, and size formatting.
//!
//! Pure domain logic mirroring `services/hf_access.py` (A14-32, A14-33, A14-70).

use std::collections::BTreeSet;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::catalog::find_speech_model;
use crate::settings::HfAccessPolicy;

/// Outcome of evaluating whether a model may be loaded or downloaded (`hf_access.AccessDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessDecision {
    LoadCached,
    BlockedByEnv,
    DownloadAllowed,
    NeedsConsent,
}

impl AccessDecision {
    /// Upstream snake_case wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoadCached => "load_cached",
            Self::BlockedByEnv => "blocked_by_env",
            Self::DownloadAllowed => "download_allowed",
            Self::NeedsConsent => "needs_consent",
        }
    }
}

/// User action chosen in the Hugging Face download consent dialog (`hf_access.ConsentAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentAction {
    Cancel,
    DownloadOnce,
    AlwaysAllow,
    OpenSettings,
}

/// A deliberate "Download once" under Never covers only the named bundled
/// speech model. The downloader still checks HF_HUB_OFFLINE and consent.
/// This effective policy is used for one transfer and is never persisted.
#[must_use]
pub fn bundled_download_policy(
    saved: HfAccessPolicy,
    component: &str,
    consent: bool,
    once_offline_model: Option<&str>,
) -> HfAccessPolicy {
    if saved == HfAccessPolicy::Never
        && consent
        && once_offline_model == Some(component)
        && find_speech_model(component).is_some_and(|model| model.key == component)
    {
        HfAccessPolicy::Ask
    } else {
        saved
    }
}

/// One error node in an exception cause chain passed to [`describe_model_download_error`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadErrorLink {
    pub text: String,
    pub errno: Option<i32>,
    pub winerror: Option<i32>,
    pub is_network: bool,
}

impl DownloadErrorLink {
    /// Construct a plain text error link.
    #[must_use]
    pub fn text(msg: impl Into<String>) -> Self {
        Self {
            text: msg.into(),
            errno: None,
            winerror: None,
            is_network: false,
        }
    }

    /// Construct an OS error link with optional `errno` and Windows `winerror`.
    #[must_use]
    pub fn os(msg: impl Into<String>, errno: Option<i32>, winerror: Option<i32>) -> Self {
        Self {
            text: msg.into(),
            errno,
            winerror,
            is_network: false,
        }
    }

    /// Construct a typed network error link (`gaierror`, `ConnectionError`, `TimeoutError`).
    #[must_use]
    pub fn network(msg: impl Into<String>) -> Self {
        Self {
            text: msg.into(),
            errno: None,
            winerror: None,
            is_network: true,
        }
    }
}

/// Returns `true` if the `HF_HUB_OFFLINE` environment value disables downloads.
///
/// Matches Python's truthy values `{"1", "true", "yes", "on"}` (trimmed, ASCII case-insensitive).
#[must_use]
pub fn is_hf_hub_offline(env_value: Option<&str>) -> bool {
    let Some(raw) = env_value else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[derive(Debug, Default)]
struct CoordinatorState {
    one_time_grants: BTreeSet<String>,
    in_flight: BTreeSet<String>,
}

/// Thread-safe coordinator for model download consent grants and in-flight request deduplication
/// (`services/hf_access.py::HuggingFaceAccessCoordinator`).
#[derive(Debug, Default)]
pub struct HuggingFaceAccessCoordinator {
    state: Mutex<CoordinatorState>,
}

impl HuggingFaceAccessCoordinator {
    /// Create a fresh coordinator with no grants or in-flight requests.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Issue a one-time download grant for `model`.
    pub fn grant_once(&self, model: &str) {
        let mut guard = self.state.lock().expect("hf access mutex poisoned");
        guard.one_time_grants.insert(model.to_owned());
    }

    /// Returns `true` if `model` currently holds an unconsumed one-time grant.
    #[must_use]
    pub fn has_grant(&self, model: &str) -> bool {
        let guard = self.state.lock().expect("hf access mutex poisoned");
        guard.one_time_grants.contains(model)
    }

    /// Evaluate access for `model` using the upstream precedence rules:
    /// 1. Cached locally -> [`AccessDecision::LoadCached`] (grant preserved).
    /// 2. `HF_HUB_OFFLINE` active -> [`AccessDecision::BlockedByEnv`] (beats grants & policy; grant preserved).
    /// 3. One-time grant present -> [`AccessDecision::DownloadAllowed`] (consumed when `consume_grant` is `true`).
    /// 4. Policy [`HfAccessPolicy::Always`] -> [`AccessDecision::DownloadAllowed`].
    /// 5. Otherwise (`Ask` / `Never`) -> [`AccessDecision::NeedsConsent`].
    #[must_use]
    pub fn evaluate_access(
        &self,
        model: &str,
        is_cached: bool,
        hf_hub_offline_env: Option<&str>,
        policy: HfAccessPolicy,
        consume_grant: bool,
    ) -> AccessDecision {
        if is_cached {
            return AccessDecision::LoadCached;
        }
        if is_hf_hub_offline(hf_hub_offline_env) {
            return AccessDecision::BlockedByEnv;
        }
        {
            let mut guard = self.state.lock().expect("hf access mutex poisoned");
            if guard.one_time_grants.contains(model) {
                if consume_grant {
                    guard.one_time_grants.remove(model);
                }
                return AccessDecision::DownloadAllowed;
            }
        }
        match policy {
            HfAccessPolicy::Always => AccessDecision::DownloadAllowed,
            HfAccessPolicy::Ask | HfAccessPolicy::Never => AccessDecision::NeedsConsent,
        }
    }

    /// Attempt to claim the exclusive download/consent slot for `model`.
    /// Returns `true` if claimed, `false` if already in flight.
    #[must_use]
    pub fn begin_request(&self, model: &str) -> bool {
        let mut guard = self.state.lock().expect("hf access mutex poisoned");
        guard.in_flight.insert(model.to_owned())
    }

    /// Release the in-flight request slot for `model`.
    pub fn end_request(&self, model: &str) {
        let mut guard = self.state.lock().expect("hf access mutex poisoned");
        guard.in_flight.remove(model);
    }

    /// Number of model download/consent requests currently in flight.
    #[must_use]
    pub fn requests_in_flight(&self) -> usize {
        let guard = self.state.lock().expect("hf access mutex poisoned");
        guard.in_flight.len()
    }

    /// Claim a batch of models, skipping duplicates, already-cached models, and models already in flight.
    #[must_use]
    pub fn claim_batch<F>(&self, models: &[&str], mut is_cached: F) -> Vec<String>
    where
        F: FnMut(&str) -> bool,
    {
        let mut guard = self.state.lock().expect("hf access mutex poisoned");
        let mut claimed = Vec::new();
        for &model in models {
            if model.is_empty() || guard.in_flight.contains(model) || is_cached(model) {
                continue;
            }
            guard.in_flight.insert(model.to_owned());
            claimed.push(model.to_owned());
        }
        claimed
    }
}

/// Format the bundled estimated download size for a speech model (`"~714 MB"`, `"~1.2 GB"`, or `""`).
///
/// Mirrors `services/hf_access.py::format_download_size` and `model_catalog.py::format_download_mb`.
#[must_use]
pub fn format_download_size(model_key: &str) -> String {
    let Some(desc) = find_speech_model(model_key) else {
        return String::new();
    };
    let total_bytes: u64 = desc.artifacts.iter().map(|a| a.size_bytes).sum();
    if total_bytes == 0 {
        return String::new();
    }
    let mb = ((total_bytes as f64) / 1_000_000.0).round_ties_even() as u64;
    if mb == 0 {
        return String::new();
    }
    format_download_mb(mb)
}

/// Format an integer megabyte download size as `"~N MB"` or `"~N.N GB"` (`>= 1000 MB`).
#[must_use]
pub fn format_download_mb(mb: u64) -> String {
    if mb >= 1000 {
        format!("~{:.1} GB", (mb as f64) / 1000.0)
    } else {
        format!("~{mb} MB")
    }
}

const MAX_CAUSE_CHAIN_DEPTH: usize = 8;

const DISK_FULL_MARKERS: &[&str] = &[
    "no space left on device",
    "[errno 28]",
    "not enough space on the disk",
    "[winerror 112]",
];

const OFFLINE_MARKERS: &[&str] = &[
    "name resolution",
    "getaddrinfo",
    "name or service not known",
    "nodename nor servname",
    "network is unreachable",
    "no route to host",
    "connection refused",
    "connecterror",
    "failed to establish a new connection",
    "max retries exceeded",
    "could not reach the download server",
    "11001",
];

/// Classify a model download exception chain (up to 8 links) into a user-facing Downloads message
/// (`services/hf_access.py::describe_model_download_error`).
///
/// Precedence: canceled -> disk full -> offline/network -> generic fallback.
#[must_use]
pub fn describe_model_download_error(model: &str, chain: &[DownloadErrorLink]) -> String {
    let inspected: Vec<&DownloadErrorLink> = chain.iter().take(MAX_CAUSE_CHAIN_DEPTH).collect();
    let joined_lower: String = inspected
        .iter()
        .map(|link| link.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");

    if joined_lower.contains("canceled") || joined_lower.contains("cancelled") {
        return format!("Download of '{model}' was canceled.");
    }

    let is_disk_full = inspected
        .iter()
        .any(|link| link.errno == Some(28) || link.winerror == Some(112))
        || DISK_FULL_MARKERS.iter().any(|m| joined_lower.contains(m));
    if is_disk_full {
        let size_raw = format_download_size(model);
        let size = size_raw.trim_start_matches('~');
        return if size.is_empty() {
            format!("Not enough disk space for '{model}'. Free up space, then retry in Downloads.")
        } else {
            format!(
                "Not enough disk space for '{model}' (about {size}). Free up space, then retry in Downloads."
            )
        };
    }

    let is_offline = inspected.iter().any(|link| link.is_network)
        || OFFLINE_MARKERS.iter().any(|m| joined_lower.contains(m));
    if is_offline {
        return format!(
            "Couldn't reach the download server for '{model}'. Check the internet connection, then retry in Downloads."
        );
    }

    format!("Couldn't download '{model}' (details in openwhisper.log). Retry in Downloads.")
}
