//! Fast Judgments (`FastJudge`, TypeSafe Jev client, `TextModelJudge`, `FollowingJudge`,
//! `FakeJudge`) and local-only meeting privacy policy (`a29-local-meeting-judgments`).
//!
//! Mirrors OpenWhisper's `services/typesafe.py` and `services/text_judge.py`.
//! Every failure returns `None` ("no judgment") so features built on a judge never crash,
//! while `is_local()` metadata allows meeting privacy callers to reject cloud judges.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ow_core::host_jobs::REMOTE_HOST;
use ow_core::{AppSettings, TypeSafeProvider, TypeSafeTextModel};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

mod openai;

use crate::error::{AiError, AiResult, CancelToken};
use crate::llm::catalog::model_spec;
use crate::llm::client::{HttpRequest, LlmTransport, TextLlmClient};
use crate::llm::profiles::{
    AUTH_FREE_API_KEY, OPENAI_BASE_URL, OPENROUTER_BASE_URL, TextLlmProfile, builtin_profile,
    is_loopback_url, provider_headers, resolve_meeting_llm_model, resolve_meeting_llm_profile,
    resolve_transcript_cleanup_model, resolve_transcript_cleanup_provider, url_host,
};
use crate::llm::protocol::GenerateRequest;

/// TypeSafe hosted System One endpoint.
pub const TYPESAFE_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
/// Pinned Jev model version (thresholds were calibrated on this release).
pub const TYPESAFE_MODEL: &str = "jev-1.13.0";
/// OpenRouter model ID for Jev 1.13.
pub const OPENROUTER_JUDGE_MODEL: &str = "typesafe/jev-1.13";
/// Credential environment variable for direct TypeSafe access.
pub const TYPESAFE_CREDENTIAL_ENV: &str = "TYPESAFE_API_KEY";
/// Default timeout for Jev judgments (seconds).
pub const JUDGE_DEFAULT_TIMEOUT_S: f64 = 4.0;
/// Default timeout for text-model judgments (seconds).
pub const TEXT_MODEL_JUDGE_TIMEOUT_S: f64 = 30.0;
/// Maximum serialized request state budget (code points).
pub const MAX_STATE_CHARS: usize = 24_000;
/// Base token overhead for JSON framing in text-model judgments.
pub const JUDGE_BASE_TOKENS: i64 = 64;
/// Output tokens reserved per question in text-model judgments.
pub const JUDGE_TOKENS_PER_QUESTION: i64 = 40;

/// Exact user-facing refusal copy for meeting privacy (`a29-local-meeting-judgments`).
pub const VOICE_NEEDS_LOCAL_JUDGE: &str =
    "Voice commands need Fast judgments on a model that runs on this computer.";
pub const REVIEW_NEEDS_LOCAL_JUDGE: &str =
    "Choose a local Fast Judgments model to check this meeting.";
pub const MEETING_NEEDS_LOCAL_JUDGE: &str =
    "Meeting fast judgments require a judge running on this computer.";

/// System prompt used when answering typed FastJudge questions with a text model.
pub const TEXT_JUDGE_SYSTEM_PROMPT: &str = "You answer narrow structured judgments about the provided JSON state. \
     Return only a single JSON object matching the requested question keys. \
     For each 'noul' question, return a number between 0.0 and 1.0 representing the probability \
     that the statement is true. For each 'choice' question, return {\"choice\": \"<number>\", \
     \"probability\": <0.0..1.0>} picking one numbered option from the criteria. \
     Never include commentary outside the JSON object.";

/// One configured route to a FastJudge backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeRoute {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub model: String,
    pub credential_env: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    pub timeout_s: f64,
    #[serde(default)]
    pub profile: Option<TextLlmProfile>,
}

impl JudgeRoute {
    /// A paired text provider would also leave this computer, through the cleanup service.
    #[must_use]
    pub fn uses_paired_host(&self) -> bool {
        self.id == REMOTE_HOST
            || self
                .profile
                .as_ref()
                .is_some_and(|profile| profile.kind == REMOTE_HOST)
    }

    /// Returns `true` when judgments stay strictly on this computer (`127.0.0.1`, `localhost`, `::1`).
    #[must_use]
    pub fn is_local(&self) -> bool {
        if let Some(profile) = &self.profile {
            profile.is_local()
        } else {
            is_loopback_url(Some(&self.endpoint))
        }
    }

    /// Hostname extracted from `endpoint`.
    #[must_use]
    pub fn host(&self) -> String {
        url_host(Some(&self.endpoint))
    }

    /// `"<name> API key"`.
    #[must_use]
    pub fn key_label(&self) -> String {
        format!("{} API key", self.name)
    }

    /// Key label with indefinite article (`"an OpenRouter API key"`, `"a TypeSafe API key"`).
    #[must_use]
    pub fn key_phrase(&self) -> String {
        let label = self.key_label();
        let starts_vowel = label
            .chars()
            .next()
            .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u'));
        if starts_vowel {
            format!("an {label}")
        } else {
            format!("a {label}")
        }
    }
}

/// Built-in direct TypeSafe Jev route (cloud — `is_local() == false`).
#[must_use]
pub fn typesafe_route() -> JudgeRoute {
    JudgeRoute {
        id: "typesafe".to_owned(),
        name: "TypeSafe".to_owned(),
        endpoint: TYPESAFE_ENDPOINT.to_owned(),
        model: TYPESAFE_MODEL.to_owned(),
        credential_env: TYPESAFE_CREDENTIAL_ENV.to_owned(),
        headers: Vec::new(),
        timeout_s: JUDGE_DEFAULT_TIMEOUT_S,
        profile: None,
    }
}

/// Built-in OpenRouter Jev route (cloud — `is_local() == false`, carries OpenWhisper attribution).
#[must_use]
pub fn openrouter_route() -> JudgeRoute {
    let or_profile = builtin_profile("openrouter").expect("openrouter builtin exists");
    JudgeRoute {
        id: "openrouter".to_owned(),
        name: "OpenRouter".to_owned(),
        endpoint: format!("{OPENROUTER_BASE_URL}/chat/completions"),
        model: OPENROUTER_JUDGE_MODEL.to_owned(),
        credential_env: "OPENROUTER_API_KEY".to_owned(),
        headers: provider_headers(&or_profile, None),
        timeout_s: JUDGE_DEFAULT_TIMEOUT_S,
        profile: None,
    }
}

/// OpenAI's Decisions API.
#[must_use]
pub fn openai_route() -> JudgeRoute {
    JudgeRoute {
        id: "openai".to_owned(),
        name: "OpenAI".to_owned(),
        endpoint: openai::OPENAI_ENDPOINT.to_owned(),
        model: openai::OPENAI_MODEL.to_owned(),
        credential_env: "OPENAI_API_KEY".to_owned(),
        headers: Vec::new(),
        timeout_s: JUDGE_DEFAULT_TIMEOUT_S,
        profile: None,
    }
}

/// The request body a route takes, or `None` when it cannot answer one of the questions.
fn encode_request(route: &JudgeRoute, state: &Value, questions: &Value) -> Option<Value> {
    if route.id == "openai" {
        return openai::request(&route.model, state, questions);
    }
    Some(json!({
        "model": route.model,
        "state": state,
        "questions": questions,
    }))
}

/// A route's reply as checked answers.
fn decode_answers(route: &JudgeRoute, body: &Value, questions: &Value) -> Option<Value> {
    if route.id == "openai" {
        return validate_answers(&openai::answers(body, questions)?, questions).ok();
    }
    validate_answers(body, questions).ok()
}

/// Resolve the text-model judge route from settings (`meeting` or `cleanup` profile).
#[must_use]
pub fn text_model_route(settings: &AppSettings) -> JudgeRoute {
    let (profile, model) = if settings.meetings.typesafe_text_model == TypeSafeTextModel::Cleanup {
        let provider = resolve_transcript_cleanup_provider(settings);
        let mut profile = crate::llm::profiles::get_profile(Some(&provider), settings)
            .or_else(|| builtin_profile("openrouter"))
            .expect("openrouter builtin exists");
        let model = resolve_transcript_cleanup_model(settings);
        // Moving cleanup alone does not authorize sending judgments to the host.
        // Keep using the previous loopback model, including its URL overrides.
        // Without one, leave the paired profile visible so construction refuses it.
        if provider == REMOTE_HOST && !model.is_empty() {
            let saved = settings
                .remote
                .remote_route_previous
                .get("text_cleanup")
                .and_then(|saved| saved["transcript_cleanup_provider"].as_str());
            if let Some(local) =
                crate::llm::profiles::get_profile(saved, settings).filter(TextLlmProfile::is_local)
            {
                profile = local;
            }
        }
        (profile, model)
    } else {
        (
            resolve_meeting_llm_profile(settings),
            resolve_meeting_llm_model(settings),
        )
    };
    let endpoint = profile
        .base_url
        .clone()
        .unwrap_or_else(|| OPENAI_BASE_URL.to_owned());
    let headers = provider_headers(&profile, None);
    JudgeRoute {
        id: format!("text_model:{}", profile.id),
        name: profile.name.clone(),
        endpoint,
        model,
        credential_env: profile.api_key_env.clone(),
        headers,
        timeout_s: TEXT_MODEL_JUDGE_TIMEOUT_S,
        profile: Some(profile),
    }
}

/// Resolve the configured [`JudgeRoute`] from settings (`typesafe`, `openrouter`, or `text_model`).
#[must_use]
pub fn route_from_settings(settings: &AppSettings) -> JudgeRoute {
    match settings.meetings.typesafe_provider {
        TypeSafeProvider::TypeSafe => typesafe_route(),
        TypeSafeProvider::OpenRouter => openrouter_route(),
        TypeSafeProvider::OpenAi => openai_route(),
        TypeSafeProvider::TextModel => text_model_route(settings),
        TypeSafeProvider::RemoteHost => JudgeRoute {
            id: REMOTE_HOST.to_owned(),
            name: settings
                .remote
                .remote_engine_client
                .as_ref()
                .and_then(|client| client.get("host_name")?.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Paired computer")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            endpoint: String::new(),
            model: String::new(),
            credential_env: String::new(),
            headers: Vec::new(),
            timeout_s: 30.0,
            profile: None,
        },
    }
}

/// Returns `true` when the configured judge route stays on this computer.
#[must_use]
pub fn route_is_local(settings: &AppSettings) -> bool {
    route_from_settings(settings).is_local()
}

/// Result of a `choice` judgment: selected option, Jev confidence in `[0.0, 1.0]`, and optional distribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceAnswer {
    pub choice: String,
    pub confidence: f64,
    #[serde(default)]
    pub probabilities: BTreeMap<String, f64>,
}

/// Cumulative usage counters tracked by concrete judge implementations.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct JudgeUsage {
    pub requests: u64,
    pub failures: u64,
    pub input_tokens: u64,
    pub last_latency_s: f64,
}

/// Key/route verification outcome for Fast Judgments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct JudgeVerifyResult {
    pub ok: bool,
    pub message: String,
}

/// Public description for the settings page. Never send request headers, keys,
/// endpoint paths or private profile metadata across the desktop bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct JudgeDestination {
    pub id: String,
    pub name: String,
    pub host: String,
    pub model: String,
    pub local: bool,
}

impl From<&JudgeRoute> for JudgeDestination {
    fn from(route: &JudgeRoute) -> Self {
        Self {
            id: route.id.clone(),
            name: route.name.clone(),
            host: if route.id == REMOTE_HOST {
                String::new()
            } else {
                route.host()
            },
            model: route.model.clone(),
            local: route.is_local(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct JudgeOptions {
    pub selected: JudgeDestination,
    pub meeting: JudgeDestination,
    pub cleanup: JudgeDestination,
}

#[must_use]
pub fn judge_options(mut settings: AppSettings) -> JudgeOptions {
    let selected = JudgeDestination::from(&route_from_settings(&settings));
    settings.meetings.typesafe_text_model = TypeSafeTextModel::Meeting;
    let meeting = JudgeDestination::from(&text_model_route(&settings));
    settings.meetings.typesafe_text_model = TypeSafeTextModel::Cleanup;
    let cleanup = JudgeDestination::from(&text_model_route(&settings));
    JudgeOptions {
        selected,
        meeting,
        cleanup,
    }
}

/// An explicit Test uses synthetic text, even with live judgments disabled.
/// A provider accepting a key or listing models does not establish that the
/// requested model can answer a structured judgment.
pub async fn verify_route(
    route: &JudgeRoute,
    transport: Arc<dyn LlmTransport>,
    llm: Option<Arc<dyn TextLlmClient>>,
    paired: Option<Arc<dyn FastJudge>>,
    api_key: Option<String>,
) -> JudgeVerifyResult {
    let failure = |message| JudgeVerifyResult { ok: false, message };
    let started = std::time::Instant::now();
    let cancel = CancelToken::new();
    let key = api_key.unwrap_or_default();
    let label = if route.id == REMOTE_HOST {
        route.name.clone()
    } else {
        format!("{} at {}", route.model, route.host())
    };
    let judge: Option<Arc<dyn FastJudge>> = if let Some(profile) = &route.profile {
        if route.model.trim().is_empty() {
            return failure(format!(
                "Choose a model for {} in Settings first.",
                route.name
            ));
        }
        if profile.requires_api_key() && key.trim().is_empty() {
            return failure(format!("Add the {} under API keys.", route.key_label()));
        }
        let Some(llm) = llm else {
            return failure("The text model client is unavailable.".into());
        };
        let Ok(judge) = TextModelJudge::new(llm, route.clone(), key) else {
            return failure(format!("Check the model configuration for {}.", route.name));
        };
        Some(Arc::new(judge))
    } else if route.id == REMOTE_HOST {
        if paired.is_none() {
            return failure("Connect to the paired computer first.".into());
        }
        paired
    } else {
        let result = TypeSafeJudge::verify_key(transport, route, &key, &cancel).await;
        if !result.ok {
            return result;
        }
        None
    };
    if let Some(judge) = judge
        && judge
            .noul(
                &json!({"text":"yes"}),
                "Is the text 'yes'?",
                None,
                Some(route.timeout_s),
                &cancel,
            )
            .await
            .is_none()
    {
        return failure(format!(
            "{label} did not return a valid answer. Check the model and connection."
        ));
    }
    JudgeVerifyResult {
        ok: true,
        message: format!(
            "{label} answered in {:.2} s.",
            started.elapsed().as_secs_f64()
        ),
    }
}

/// Core async trait for Fast Judgments (voice routing, meeting live signals, citations, review).
#[async_trait]
pub trait FastJudge: Send + Sync {
    /// Ask one or more typed questions (`{name: {type, instructions, criteria?}}`) against `state`.
    /// Every transport/parse failure returns `None` ("no judgment").
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value>;

    /// The model ID answering judgments (`""` when unavailable).
    fn model(&self) -> String;

    /// Returns `true` ONLY when judgments execute on a loopback / local server on this computer.
    /// Meeting privacy callers MUST check this before sending meeting excerpts (`a29-local-meeting-judgments`).
    fn is_local(&self) -> bool;

    /// Convenience helper for a single yes/no probability question (`type: "noul"`).
    async fn noul(
        &self,
        state: &Value,
        instructions: &str,
        criteria: Option<&Value>,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<f64> {
        let mut q = Map::new();
        q.insert("type".to_owned(), Value::String("noul".to_owned()));
        q.insert(
            "instructions".to_owned(),
            Value::String(instructions.to_owned()),
        );
        if let Some(c) = criteria
            && !c.is_null()
        {
            q.insert("criteria".to_owned(), c.clone());
        }
        let questions = json!({ "q": Value::Object(q) });
        let answers = self.judge(state, &questions, timeout_s, cancel).await?;
        answers.get("q").and_then(Value::as_f64)
    }

    /// Convenience helper for a single multiple-choice question (`type: "choice"`).
    async fn choice(
        &self,
        state: &Value,
        instructions: &str,
        criteria: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<ChoiceAnswer> {
        let questions = json!({
            "q": {
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }
        });
        let answers = self.judge(state, &questions, timeout_s, cancel).await?;
        let ans = answers.get("q")?.as_object()?;
        let choice = ans.get("choice")?.as_str()?.to_owned();
        let confidence = ans.get("confidence")?.as_f64()?;
        let mut probabilities = BTreeMap::new();
        if let Some(probs) = ans.get("probabilities").and_then(Value::as_object) {
            for (k, v) in probs {
                if let Some(p) = v.as_f64() {
                    probabilities.insert(k.clone(), p);
                }
            }
        }
        Some(ChoiceAnswer {
            choice,
            confidence,
            probabilities,
        })
    }
}

/// Meeting privacy purpose for enforcing local-only judgments (`a29-local-meeting-judgments`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalJudgePurpose {
    VoiceCommands,
    InsightReview,
    LiveMeetingSignals,
}

/// Enforce `a29-local-meeting-judgments`: accept a judge ONLY when `judge.is_local()` is `true`.
/// Returns `Err(AiError::LocalJudgeRequired(_))` with the exact user-facing sentence if the judge
/// is absent or hosted in the cloud.
pub fn require_local_judge(
    judge: Option<Arc<dyn FastJudge>>,
    purpose: LocalJudgePurpose,
) -> AiResult<Arc<dyn FastJudge>> {
    let refusal = match purpose {
        LocalJudgePurpose::VoiceCommands => VOICE_NEEDS_LOCAL_JUDGE,
        LocalJudgePurpose::InsightReview => REVIEW_NEEDS_LOCAL_JUDGE,
        LocalJudgePurpose::LiveMeetingSignals => MEETING_NEEDS_LOCAL_JUDGE,
    };
    match judge {
        Some(j) if j.is_local() => Ok(j),
        _ => Err(AiError::LocalJudgeRequired(refusal.to_owned())),
    }
}

/// Validate a Jev/SystemOne JSON response body against the asked `questions`.
///
/// Rules:
/// - Every asked question must be answered with no missing or extra keys.
/// - Accepts both canonical TypeSafe wrapped answers (`{"type":"noul","noul":p}`,
///   `{"type":"score","score":s,"confidence"?:c}`) and compact unwrapped numeric values.
/// - `noul`: numeric float in `[0.0, 1.0]` (booleans rejected).
/// - `choice`: `{choice, confidence?, probabilities?}` with `choice` in `criteria` (object or array),
///   optional `confidence` in `[0.0, 1.0]`, and optional `probabilities` object.
/// - `score`: numeric in `[0, max_score]` where `max_score` is `criteria.len() - 1` (or `0` when absent).
pub fn validate_answers(body: &Value, questions: &Value) -> AiResult<Value> {
    let q_map = questions
        .as_object()
        .ok_or_else(|| AiError::Judge("questions must be an object".to_owned()))?;
    let ans_map = body
        .as_object()
        .and_then(|b| b.get("answers"))
        .and_then(Value::as_object)
        .ok_or_else(|| AiError::Judge("response missing answers object".to_owned()))?;

    for key in ans_map.keys() {
        if !q_map.contains_key(key) {
            return Err(AiError::Judge(format!("unexpected answer key '{key}'")));
        }
    }

    let mut validated = Map::new();
    for (name, spec) in q_map {
        let qtype = spec
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| AiError::Judge(format!("question '{name}' missing type")))?;
        let raw = ans_map
            .get(name)
            .ok_or_else(|| AiError::Judge(format!("missing answer for '{name}'")))?;

        match qtype {
            "noul" => {
                let num_val = if let Some(obj) = raw.as_object() {
                    if let Some(t) = obj.get("type").and_then(Value::as_str)
                        && t != "noul"
                    {
                        return Err(AiError::Judge(format!(
                            "answer for '{name}' has wrong type '{t}'"
                        )));
                    }
                    obj.get("noul").ok_or_else(|| {
                        AiError::Judge(format!("noul answer for '{name}' missing 'noul' value"))
                    })?
                } else {
                    raw
                };
                if num_val.is_boolean() {
                    return Err(AiError::Judge(format!(
                        "noul answer for '{name}' cannot be boolean"
                    )));
                }
                let p = num_val.as_f64().ok_or_else(|| {
                    AiError::Judge(format!("noul answer for '{name}' must be a number"))
                })?;
                if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                    return Err(AiError::Judge(format!(
                        "noul probability for '{name}' out of [0, 1]"
                    )));
                }
                validated.insert(name.clone(), json!(p));
            }
            "choice" => {
                let valid_choices: Vec<&str> = match spec.get("criteria") {
                    Some(Value::Object(map)) => map.keys().map(String::as_str).collect(),
                    Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).collect(),
                    _ => {
                        return Err(AiError::Judge(format!("choice '{name}' missing criteria")));
                    }
                };
                if valid_choices.is_empty() {
                    return Err(AiError::Judge(format!("choice '{name}' missing criteria")));
                }
                let obj = raw.as_object().ok_or_else(|| {
                    AiError::Judge(format!("choice answer for '{name}' must be an object"))
                })?;
                if let Some(t) = obj.get("type").and_then(Value::as_str)
                    && t != "choice"
                {
                    return Err(AiError::Judge(format!(
                        "answer for '{name}' has wrong type '{t}'"
                    )));
                }
                let choice = obj
                    .get("choice")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AiError::Judge(format!("choice '{name}' missing choice")))?;
                if !valid_choices.contains(&choice) {
                    return Err(AiError::Judge(format!(
                        "choice '{choice}' not in criteria for '{name}'"
                    )));
                }
                let conf = match obj.get("confidence") {
                    None | Some(Value::Null) => 0.0,
                    Some(conf_val) => {
                        if conf_val.is_boolean() {
                            return Err(AiError::Judge(format!(
                                "confidence for '{name}' cannot be boolean"
                            )));
                        }
                        let c = conf_val.as_f64().ok_or_else(|| {
                            AiError::Judge(format!("confidence for '{name}' must be numeric"))
                        })?;
                        if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                            return Err(AiError::Judge(format!(
                                "confidence for '{name}' out of [0, 1]"
                            )));
                        }
                        c
                    }
                };
                let mut entry = Map::new();
                entry.insert("choice".to_owned(), Value::String(choice.to_owned()));
                entry.insert("confidence".to_owned(), json!(conf));
                match obj.get("probabilities") {
                    None | Some(Value::Null) => {}
                    Some(Value::Object(probs)) => {
                        let mut clean_probs = Map::new();
                        for (k, v) in probs {
                            if !v.is_boolean()
                                && let Some(p) = v.as_f64()
                                && p.is_finite()
                                && (0.0..=1.0).contains(&p)
                            {
                                clean_probs.insert(k.clone(), json!(p));
                            }
                        }
                        entry.insert("probabilities".to_owned(), Value::Object(clean_probs));
                    }
                    Some(_) => {
                        return Err(AiError::Judge(format!(
                            "probabilities for '{name}' must be an object"
                        )));
                    }
                }
                validated.insert(name.clone(), Value::Object(entry));
            }
            "score" => {
                let (score_val, conf_opt) = if let Some(obj) = raw.as_object() {
                    if let Some(t) = obj.get("type").and_then(Value::as_str)
                        && t != "score"
                    {
                        return Err(AiError::Judge(format!(
                            "answer for '{name}' has wrong type '{t}'"
                        )));
                    }
                    let sv = obj.get("score").ok_or_else(|| {
                        AiError::Judge(format!("score answer for '{name}' missing 'score' value"))
                    })?;
                    (sv, obj.get("confidence"))
                } else {
                    (raw, None)
                };
                if score_val.is_boolean() {
                    return Err(AiError::Judge(format!(
                        "score for '{name}' cannot be boolean"
                    )));
                }
                let max_score = match spec.get("criteria") {
                    Some(Value::Array(a)) => a.len().saturating_sub(1) as f64,
                    Some(Value::Object(m)) => m.len().saturating_sub(1) as f64,
                    _ => 0.0,
                };
                let s = score_val
                    .as_f64()
                    .ok_or_else(|| AiError::Judge(format!("score for '{name}' must be numeric")))?;
                if !s.is_finite() || s < 0.0 || s > max_score {
                    return Err(AiError::Judge(format!(
                        "score for '{name}' out of [0, {max_score}]"
                    )));
                }
                if let Some(cv) = conf_opt
                    && !cv.is_null()
                {
                    if cv.is_boolean() {
                        return Err(AiError::Judge(format!(
                            "confidence for '{name}' cannot be boolean"
                        )));
                    }
                    let c = cv.as_f64().ok_or_else(|| {
                        AiError::Judge(format!("confidence for '{name}' must be numeric"))
                    })?;
                    if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                        return Err(AiError::Judge(format!(
                            "confidence for '{name}' out of [0, 1]"
                        )));
                    }
                }
                validated.insert(name.clone(), json!(s));
            }
            other => {
                return Err(AiError::Judge(format!(
                    "unsupported question type '{other}'"
                )));
            }
        }
    }
    Ok(Value::Object(validated))
}

/// Map an HTTP status code from a Jev/TypeSafe verification probe into its exact user-facing
/// outcome (`services.typesafe.py:_status_outcome`).
#[must_use]
pub fn status_outcome(status: u16, host: &str, route: &JudgeRoute) -> JudgeVerifyResult {
    match status {
        200 => JudgeVerifyResult {
            ok: true,
            message: format!("{host} accepted the key."),
        },
        401 => JudgeVerifyResult {
            ok: false,
            message: format!("{host} rejected the key (HTTP 401)."),
        },
        402 => JudgeVerifyResult {
            ok: false,
            message: format!(
                "{host} accepted the key, but the account is out of credits (HTTP 402)."
            ),
        },
        403 => JudgeVerifyResult {
            ok: false,
            message: format!("{host} accepted the key but denied access (HTTP 403)."),
        },
        404 if route.id == "openrouter" => JudgeVerifyResult {
            ok: false,
            message: format!(
                "{host} has no route to {} for this key (HTTP 404). Check the provider and privacy settings on your OpenRouter account.",
                route.model
            ),
        },
        429 => JudgeVerifyResult {
            ok: true,
            message: format!("{host} accepted the key but is rate limiting it (HTTP 429)."),
        },
        other => JudgeVerifyResult {
            ok: false,
            message: format!("{host} answered HTTP {other}."),
        },
    }
}

/// TypeSafe / Jev HTTP judge backed by any [`LlmTransport`].
pub struct TypeSafeJudge {
    transport: Arc<dyn LlmTransport>,
    route: JudgeRoute,
    api_key: String,
    usage: Mutex<JudgeUsage>,
}

impl TypeSafeJudge {
    /// Construct a new TypeSafe judge. Returns an error if the API key is empty on a route
    /// requiring authentication.
    pub fn new(
        transport: Arc<dyn LlmTransport>,
        route: JudgeRoute,
        api_key: impl Into<String>,
    ) -> AiResult<Self> {
        let key = api_key.into();
        if !route.credential_env.is_empty() && key.trim().is_empty() {
            return Err(AiError::Validation(format!(
                "{} API key is required",
                route.name
            )));
        }
        Ok(Self {
            transport,
            route,
            api_key: key,
            usage: Mutex::new(JudgeUsage::default()),
        })
    }

    /// Return the underlying [`JudgeRoute`].
    #[must_use]
    pub fn route(&self) -> &JudgeRoute {
        &self.route
    }

    /// Snapshot cumulative usage metrics.
    #[must_use]
    pub fn usage(&self) -> JudgeUsage {
        self.usage.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Verify a TypeSafe or OpenRouter Jev key without echoing response bodies.
    pub async fn verify_key(
        transport: Arc<dyn LlmTransport>,
        route: &JudgeRoute,
        api_key: &str,
        cancel: &CancelToken,
    ) -> JudgeVerifyResult {
        if api_key.trim().is_empty() {
            return JudgeVerifyResult {
                ok: false,
                message: format!("{} API key is required.", route.name),
            };
        }
        let questions = json!({
            "ping": {
                "type": "noul",
                "instructions": "Is the text 'yes'?"
            }
        });
        let payload = encode_request(route, &json!({ "text": "yes" }), &questions);
        let mut headers = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            (
                "Authorization".to_owned(),
                format!("Bearer {}", api_key.trim()),
            ),
        ];
        headers.extend(route.headers.clone());

        let resp = transport
            .send(
                HttpRequest {
                    method: "POST".to_owned(),
                    url: route.endpoint.clone(),
                    headers,
                    body: payload.map(|p| p.to_string()),
                    timeout_s: Some(10.0),
                },
                cancel,
            )
            .await;

        let host = route.host();
        match resp {
            Err(_) => JudgeVerifyResult {
                ok: false,
                message: format!("Couldn't reach {host}."),
            },
            Ok(r) if r.status == 200 => match serde_json::from_str::<Value>(&r.body) {
                Ok(parsed) if decode_answers(route, &parsed, &questions).is_some() => {
                    status_outcome(200, &host, route)
                }
                _ => JudgeVerifyResult {
                    ok: false,
                    message: format!("{host} answered, but not with a valid judgment."),
                },
            },
            Ok(r) => status_outcome(r.status, &host, route),
        }
    }
}

#[async_trait]
impl FastJudge for TypeSafeJudge {
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value> {
        if cancel.is_cancelled() || !questions.as_object().is_some_and(|m| !m.is_empty()) {
            return None;
        }
        let body = encode_request(&self.route, state, questions)?.to_string();
        if body.chars().count() > MAX_STATE_CHARS {
            return None;
        }

        let budget = timeout_s
            .map(|t| t.min(self.route.timeout_s))
            .unwrap_or(self.route.timeout_s);
        let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        if !self.api_key.is_empty() {
            headers.push((
                "Authorization".to_owned(),
                format!("Bearer {}", self.api_key),
            ));
        }
        headers.extend(self.route.headers.clone());

        let started = std::time::Instant::now();
        let resp = self
            .transport
            .send(
                HttpRequest {
                    method: "POST".to_owned(),
                    url: self.route.endpoint.clone(),
                    headers,
                    body: Some(body),
                    timeout_s: Some(budget),
                },
                cancel,
            )
            .await;

        let elapsed = started.elapsed().as_secs_f64();
        let result = match resp {
            Ok(r) if (200..300).contains(&r.status) => {
                let parsed = serde_json::from_str::<Value>(&r.body).ok();
                let tokens = parsed
                    .as_ref()
                    .and_then(|v| v.get("usage"))
                    .and_then(|u| u.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let valid = parsed.and_then(|v| decode_answers(&self.route, &v, questions));
                (valid, tokens)
            }
            _ => (None, 0),
        };

        if let Ok(mut u) = self.usage.lock() {
            u.requests += 1;
            u.last_latency_s = elapsed;
            if result.0.is_some() {
                u.input_tokens += result.1;
            } else {
                u.failures += 1;
            }
        }
        result.0
    }

    fn model(&self) -> String {
        self.route.model.clone()
    }

    fn is_local(&self) -> bool {
        self.route.is_local()
    }
}

// ---------------------------------------------------------------------------
// TextModelJudge (`services/text_judge.py`)
// ---------------------------------------------------------------------------

/// Compute Jev's choice confidence `(p - 1/n) / (1 - 1/n)` clamped to `[0.0, 1.0]`.
#[must_use]
pub fn choice_confidence(probability: f64, option_count: usize) -> f64 {
    if option_count <= 1 {
        return probability.clamp(0.0, 1.0);
    }
    let baseline = 1.0 / (option_count as f64);
    ((probability - baseline) / (1.0 - baseline)).clamp(0.0, 1.0)
}

/// Strip `<think>...</think>` blocks (ASCII case-insensitive) and extract the outermost JSON object.
pub fn extract_json_object(text: &str) -> AiResult<Value> {
    let mut cleaned = String::with_capacity(text.len());
    // ASCII lowercase preserves exact UTF-8 byte offsets even for multi-byte chars like `İ`/`ẞ`.
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(open_rel) = lower[cursor..].find("<think>") {
        let open = cursor + open_rel;
        cleaned.push_str(&text[cursor..open]);
        if let Some(close_rel) = lower[open + 7..].find("</think>") {
            cursor = open + 7 + close_rel + 8;
        } else {
            // Unclosed `<think>` hides the remainder of the response.
            cursor = text.len();
            break;
        }
    }
    cleaned.push_str(&text[cursor..]);

    let start = cleaned
        .find('{')
        .ok_or_else(|| AiError::Judge("answer is not a JSON object".to_owned()))?;
    let end = cleaned
        .rfind('}')
        .ok_or_else(|| AiError::Judge("answer is not a JSON object".to_owned()))?;
    if end < start {
        return Err(AiError::Judge("answer is not a JSON object".to_owned()));
    }
    let val: Value = serde_json::from_str(&cleaned[start..=end])
        .map_err(|_| AiError::Judge("answer is not valid JSON".to_owned()))?;
    if !val.is_object() {
        return Err(AiError::Judge("answer is not a JSON object".to_owned()));
    }
    Ok(val)
}

/// Render FastJudge questions into `(shown_questions, option_labels, json_schema)`
/// matching `services.text_judge.py:render`.
pub fn render_text_judge_questions(
    questions: &Value,
) -> AiResult<(Value, BTreeMap<String, Vec<String>>, Value)> {
    let q_map = questions
        .as_object()
        .ok_or_else(|| AiError::Judge("questions must be an object".to_owned()))?;
    if q_map.is_empty() {
        return Err(AiError::Judge("questions cannot be empty".to_owned()));
    }

    let mut shown = Map::new();
    let mut labels: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut props = Map::new();
    let mut required = Vec::new();

    for (name, spec) in q_map {
        let qtype = spec
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| AiError::Judge(format!("question '{name}' missing type")))?;
        match qtype {
            "noul" => {
                let mut item = Map::new();
                item.insert("type".to_owned(), Value::String("noul".to_owned()));
                if let Some(instr) = spec.get("instructions") {
                    item.insert("instructions".to_owned(), instr.clone());
                }
                if let Some(crit) = spec.get("criteria").and_then(Value::as_object)
                    && !crit.is_empty()
                {
                    item.insert("criteria".to_owned(), Value::Object(crit.clone()));
                }
                shown.insert(name.clone(), Value::Object(item));
                props.insert(name.clone(), json!({ "type": "number" }));
                required.push(Value::String(name.clone()));
            }
            "choice" => {
                let crit = spec
                    .get("criteria")
                    .and_then(Value::as_object)
                    .filter(|m| !m.is_empty())
                    .ok_or_else(|| AiError::Judge(format!("choice '{name}' missing criteria")))?;
                let mut numbered = Map::new();
                let mut opt_labels = Vec::new();
                let mut enum_vals = Vec::new();
                for (idx, (k, desc)) in crit.iter().enumerate() {
                    let num = (idx + 1).to_string();
                    opt_labels.push(k.clone());
                    enum_vals.push(Value::String(num.clone()));
                    let mut entry = Map::new();
                    entry.insert("name".to_owned(), Value::String(k.clone()));
                    if let Some(d) = desc.as_str() {
                        entry.insert("means".to_owned(), Value::String(d.to_owned()));
                    }
                    numbered.insert(num, Value::Object(entry));
                }
                labels.insert(name.clone(), opt_labels);
                let mut item = Map::new();
                item.insert("type".to_owned(), Value::String("choice".to_owned()));
                if let Some(instr) = spec.get("instructions") {
                    item.insert("instructions".to_owned(), instr.clone());
                }
                item.insert("options".to_owned(), Value::Object(numbered));
                shown.insert(name.clone(), Value::Object(item));
                props.insert(
                    name.clone(),
                    json!({
                        "type": "object",
                        "properties": {
                            "option": { "type": "string", "enum": enum_vals },
                            "probability": { "type": "number" }
                        },
                        "required": ["option", "probability"],
                        "additionalProperties": false
                    }),
                );
                required.push(Value::String(name.clone()));
            }
            "score" => {
                return Err(AiError::Judge(
                    "score questions are not supported by text-model judge".to_owned(),
                ));
            }
            other => {
                return Err(AiError::Judge(format!(
                    "unsupported question type '{other}'"
                )));
            }
        }
    }

    let schema = json!({
        "type": "object",
        "properties": Value::Object(props),
        "required": Value::Array(required),
        "additionalProperties": false
    });
    Ok((Value::Object(shown), labels, schema))
}

/// Parse a text-model judge reply into validated FastJudge answers (`services.text_judge.py:parse`).
/// Accepts both `"option"` (string `"1"` or integer `1`) and `"choice"` for backwards compatibility.
pub fn parse_text_judge_response(
    text: &str,
    questions: &Value,
    labels: &BTreeMap<String, Vec<String>>,
) -> AiResult<Value> {
    let q_map = questions
        .as_object()
        .ok_or_else(|| AiError::Judge("questions must be an object".to_owned()))?;
    let parsed = extract_json_object(text)?;
    let map = parsed
        .as_object()
        .ok_or_else(|| AiError::Judge("answer is not a JSON object".to_owned()))?;

    let mut answers = Map::new();
    for (name, spec) in q_map {
        let qtype = spec
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| AiError::Judge(format!("question '{name}' missing type")))?;
        let item = map
            .get(name)
            .ok_or_else(|| AiError::Judge(format!("missing answer for '{name}'")))?;
        match qtype {
            "noul" => {
                if item.is_boolean() {
                    return Err(AiError::Judge(format!(
                        "noul answer for '{name}' cannot be boolean"
                    )));
                }
                let p = item.as_f64().ok_or_else(|| {
                    AiError::Judge(format!("noul answer for '{name}' must be a number"))
                })?;
                if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                    return Err(AiError::Judge(format!(
                        "noul probability for '{name}' out of [0, 1]"
                    )));
                }
                answers.insert(name.clone(), json!(p));
            }
            "choice" => {
                let opt_labels = labels
                    .get(name)
                    .ok_or_else(|| AiError::Judge(format!("missing labels for '{name}'")))?;
                let cobj = item.as_object().ok_or_else(|| {
                    AiError::Judge(format!("choice answer for '{name}' must be an object"))
                })?;
                let raw_opt = cobj
                    .get("option")
                    .or_else(|| cobj.get("choice"))
                    .ok_or_else(|| AiError::Judge(format!("choice '{name}' missing option")))?;
                let resolved = match raw_opt {
                    Value::String(s) => {
                        if s.bytes().all(|b| b.is_ascii_digit()) && !s.is_empty() {
                            let idx = s.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                            idx.and_then(|i| opt_labels.get(i))
                                .cloned()
                                .ok_or_else(|| {
                                    AiError::Judge(format!("unknown option '{s}' for '{name}'"))
                                })?
                        } else if opt_labels.iter().any(|l| l == s) {
                            s.clone()
                        } else {
                            return Err(AiError::Judge(format!(
                                "unknown option '{s}' for '{name}'"
                            )));
                        }
                    }
                    Value::Number(n) if n.is_u64() => {
                        let idx = n
                            .as_u64()
                            .and_then(|v| usize::try_from(v).ok())
                            .and_then(|v| v.checked_sub(1));
                        idx.and_then(|i| opt_labels.get(i))
                            .cloned()
                            .ok_or_else(|| {
                                AiError::Judge(format!("unknown option '{n}' for '{name}'"))
                            })?
                    }
                    _ => {
                        return Err(AiError::Judge(format!(
                            "choice '{name}' option must be a numbered string or integer"
                        )));
                    }
                };
                let prob_val = cobj
                    .get("probability")
                    .or_else(|| cobj.get("confidence"))
                    .ok_or_else(|| {
                        AiError::Judge(format!("choice '{name}' missing probability"))
                    })?;
                if prob_val.is_boolean() {
                    return Err(AiError::Judge(format!(
                        "probability for '{name}' cannot be boolean"
                    )));
                }
                let prob = prob_val.as_f64().ok_or_else(|| {
                    AiError::Judge(format!("probability for '{name}' must be numeric"))
                })?;
                if !prob.is_finite() || !(0.0..=1.0).contains(&prob) {
                    return Err(AiError::Judge(format!(
                        "probability for '{name}' out of [0, 1]"
                    )));
                }
                let conf = choice_confidence(prob, opt_labels.len());
                answers.insert(
                    name.clone(),
                    json!({ "choice": resolved, "confidence": conf }),
                );
            }
            other => {
                return Err(AiError::Judge(format!(
                    "unsupported question type '{other}'"
                )));
            }
        }
    }
    validate_answers(&json!({ "answers": Value::Object(answers) }), questions)
}

/// Format a sanitized user-facing failure sentence for a text-model judge probe
/// (`services.text_judge.py:_failure_reason`, never quoting raw error bodies).
#[must_use]
pub fn text_judge_failure_reason(
    error_class: &str,
    status: Option<u16>,
    route: &JudgeRoute,
    where_label: &str,
    timeout_s: f64,
) -> String {
    let host = route.host();
    if let Some(code) = status {
        return match code {
            401 | 403 => format!("{host} rejected the key (HTTP {code})."),
            404 => format!("{host} has no model {} (HTTP 404).", route.model),
            429 => format!("{host} is rate limiting requests (HTTP 429)."),
            other => format!("{host} answered HTTP {other}."),
        };
    }
    match error_class {
        "APITimeoutError" | "TimeoutError" => {
            let secs = if (timeout_s.fract()).abs() < 1e-9 {
                format!("{timeout_s:.0}")
            } else {
                format!("{timeout_s:.1}")
            };
            format!("{where_label} did not answer within {secs} s.")
        }
        "APIConnectionError" => format!("Couldn't reach {host}."),
        _ => format!("{where_label} could not answer."),
    }
}

/// Check that a judgment fits in the model's context window (`(sys + content) / 3 + 32 + max_tokens`).
pub fn fit_context(
    profile: &TextLlmProfile,
    model: &str,
    content_chars: usize,
    max_tokens: i64,
) -> AiResult<()> {
    let spec = model_spec(profile, model)?;
    let total_chars = TEXT_JUDGE_SYSTEM_PROMPT.chars().count() + content_chars;
    let needed = (total_chars as i64) / 3 + 32 + max_tokens;
    if needed > spec.context_window {
        return Err(AiError::ContextTooSmall {
            window: spec.context_window,
            needed,
        });
    }
    Ok(())
}

/// Judge backed by any [`TextLlmClient`] (local Ollama/LM Studio/vLLM or hosted text model).
pub struct TextModelJudge {
    llm: Arc<dyn TextLlmClient>,
    route: JudgeRoute,
    api_key: String,
    usage: Mutex<JudgeUsage>,
}

// A following judge can be rebuilt for each question. Remember a server's
// explicit refusal across those calls, scoped to the exact endpoint and model.
static PLAIN_JSON_ONLY: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

fn refused_schema(error: &AiError) -> bool {
    if !matches!(error.http_status(), Some(400 | 422)) {
        return false;
    }
    let message =
        format!("{} {}", error, error.provider_message().unwrap_or_default()).to_lowercase();
    message.contains("response_format") || message.contains("json_schema")
}

impl TextModelJudge {
    /// Construct a new `TextModelJudge`. Requires `route.profile` to be `Some`.
    pub fn new(
        llm: Arc<dyn TextLlmClient>,
        route: JudgeRoute,
        api_key: impl Into<String>,
    ) -> AiResult<Self> {
        if route.profile.is_none() {
            return Err(AiError::Validation(
                "the text-model route needs a text model profile".to_owned(),
            ));
        }
        if route.uses_paired_host() {
            return Err(AiError::Validation(
                "Choose the paired computer separately for Fast judgments.".to_owned(),
            ));
        }
        let mut key = api_key.into();
        if key.trim().is_empty() && route.credential_env.is_empty() {
            key = AUTH_FREE_API_KEY.to_owned();
        }
        Ok(Self {
            llm,
            route,
            api_key: key,
            usage: Mutex::new(JudgeUsage::default()),
        })
    }

    #[must_use]
    pub fn usage(&self) -> JudgeUsage {
        self.usage.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[async_trait]
impl FastJudge for TextModelJudge {
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value> {
        let profile = self.route.profile.as_ref()?;
        let q_map = questions.as_object()?;
        if q_map.is_empty() || cancel.is_cancelled() {
            return None;
        }

        let (shown_questions, choice_maps, schema) = render_text_judge_questions(questions).ok()?;

        let user_content = json!({
            "state": state,
            "questions": shown_questions,
        })
        .to_string();

        let max_tokens = JUDGE_BASE_TOKENS + (q_map.len() as i64) * JUDGE_TOKENS_PER_QUESTION;
        let length = user_content.chars().count();
        if length > MAX_STATE_CHARS
            || fit_context(profile, &self.route.model, length, max_tokens).is_err()
        {
            return None;
        }

        let budget = timeout_s
            .map(|t| t.min(self.route.timeout_s))
            .unwrap_or(self.route.timeout_s);
        if budget <= 0.0 {
            return None;
        }
        let mut req =
            GenerateRequest::simple(&self.route.model, TEXT_JUDGE_SYSTEM_PROMPT, &user_content);
        req.cancel = cancel.clone();
        req.reasoning_level = Some("off".into());
        req.options = json!({
            "temperature": 0,
            "max_tokens": max_tokens,
            "timeout": budget,
        });
        let target = (self.route.endpoint.clone(), self.route.model.clone());
        let structured = !PLAIN_JSON_ONLY
            .lock()
            .is_ok_and(|cache| cache.contains(&target));
        if structured {
            req.options["response_format"] = json!({
                "type": "json_schema",
                "json_schema": { "name": "judgments", "strict": true, "schema": schema }
            });
        }

        let started = std::time::Instant::now();
        let mut resp = self.llm.complete(profile, &self.api_key, req.clone()).await;
        let remaining = budget - started.elapsed().as_secs_f64();
        if structured
            && remaining > 0.0
            && !cancel.is_cancelled()
            && resp.as_ref().is_err_and(refused_schema)
        {
            if let Ok(mut cache) = PLAIN_JSON_ONLY.lock() {
                if cache.len() >= 64 {
                    cache.pop_front();
                }
                cache.push_back(target);
            }
            req.options.as_object_mut()?.remove("response_format");
            req.options["timeout"] = json!(remaining);
            resp = self.llm.complete(profile, &self.api_key, req).await;
        }
        let elapsed = started.elapsed().as_secs_f64();

        let parsed = match resp {
            Ok(res) => {
                let input_tokens = res.usage.as_ref().map(|u| u.prompt_tokens).unwrap_or(0);
                let mapped = parse_text_judge_response(&res.text, questions, &choice_maps).ok();
                (mapped, input_tokens)
            }
            Err(_) => (None, 0),
        };

        if let Ok(mut u) = self.usage.lock() {
            u.requests += 1;
            u.last_latency_s = elapsed;
            if parsed.0.is_some() {
                u.input_tokens += parsed.1;
            } else {
                u.failures += 1;
            }
        }
        parsed.0
    }

    fn model(&self) -> String {
        self.route.model.clone()
    }

    fn is_local(&self) -> bool {
        self.route.is_local()
    }
}

/// Build the judge named in Settings > Fast judgments, or `None` when Fast judgments are off or
/// the chosen route's key is missing (mirrors `judge_from_settings`).
///
/// `lookup_key` resolves a credential from its environment-variable name.
pub fn judge_from_settings(
    settings: &AppSettings,
    transport: Arc<dyn LlmTransport>,
    llm: Option<Arc<dyn TextLlmClient>>,
    lookup_key: &dyn Fn(&JudgeRoute) -> Option<String>,
) -> Option<Arc<dyn FastJudge>> {
    if !settings.meetings.typesafe_enabled {
        return None;
    }
    let route = route_from_settings(settings);
    if route.uses_paired_host() {
        // Only an explicit Fast judgments route may use the app's paired client.
        return None;
    }
    let needs_key = route
        .profile
        .as_ref()
        .map_or(!route.credential_env.is_empty(), |p| p.requires_api_key());
    let key = if needs_key {
        lookup_key(&route).filter(|k| !k.trim().is_empty())?
    } else {
        AUTH_FREE_API_KEY.to_owned()
    };
    if route.profile.is_some() {
        let judge = TextModelJudge::new(llm?, route, key).ok()?;
        return Some(Arc::new(judge));
    }
    let judge = TypeSafeJudge::new(transport, route, key).ok()?;
    Some(Arc::new(judge))
}

/// Judge wrapper that delegates to whichever [`FastJudge`] a provider closure currently returns.
pub struct FollowingJudge {
    provider: Arc<dyn Fn() -> Option<Arc<dyn FastJudge>> + Send + Sync>,
}

impl FollowingJudge {
    #[must_use]
    pub fn new(provider: Arc<dyn Fn() -> Option<Arc<dyn FastJudge>> + Send + Sync>) -> Self {
        Self { provider }
    }
}

#[async_trait]
impl FastJudge for FollowingJudge {
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value> {
        let current = (self.provider)()?;
        current.judge(state, questions, timeout_s, cancel).await
    }

    fn model(&self) -> String {
        (self.provider)().map(|j| j.model()).unwrap_or_default()
    }

    fn is_local(&self) -> bool {
        (self.provider)().is_some_and(|j| j.is_local())
    }
}

/// Deterministic test double implementing [`FastJudge`] with configurable `is_local` flag.
pub struct FakeJudge {
    model: String,
    local: bool,
    answers: Mutex<VecDeque<Option<Value>>>,
    recorded: Mutex<Vec<(Value, Value)>>,
}

impl FakeJudge {
    /// Create a `FakeJudge` declaring whether it simulates a local (`true`) or cloud (`false`) judge.
    #[must_use]
    pub fn new(model: impl Into<String>, is_local: bool) -> Self {
        Self {
            model: model.into(),
            local: is_local,
            answers: Mutex::new(VecDeque::new()),
            recorded: Mutex::new(Vec::new()),
        }
    }

    /// Push the next scripted answer map (`Some(json!({...}))` or `None` for failure).
    pub fn push_answer(&self, answer: Option<Value>) {
        if let Ok(mut q) = self.answers.lock() {
            q.push_back(answer);
        }
    }

    /// Inspect all `(state, questions)` calls received by this fake judge.
    #[must_use]
    pub fn recorded_calls(&self) -> Vec<(Value, Value)> {
        self.recorded.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

#[async_trait]
impl FastJudge for FakeJudge {
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        _timeout_s: Option<f64>,
        cancel: &CancelToken,
    ) -> Option<Value> {
        if cancel.is_cancelled() {
            return None;
        }
        if let Ok(mut rec) = self.recorded.lock() {
            rec.push((state.clone(), questions.clone()));
        }
        self.answers
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .flatten()
    }

    fn model(&self) -> String {
        self.model.clone()
    }

    fn is_local(&self) -> bool {
        self.local
    }
}
