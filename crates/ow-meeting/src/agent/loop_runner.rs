//! Native in-process Rust Meeting Agent loop (`NativeAgentCore`) and installed-agent
//! pass delegation (`InstalledAgentCore`).
//!
//! Enforces every `a26-*` / `a27-*` contract:
//! - Pure in-process Rust loop over `ow_ai::llm::TextLlmClient::stream_with_tools` (NO Node/Bun sidecars).
//! - Serialized pass mutex per core; queued passes start their wall/stall budgets when they run (`a27-queued-pass-budget`).
//! - Generation-scoped `cancel()` aborting active and queued passes (`a27-cancel-every-pass`).
//! - Request-scoped tool authority (`"Meeting request is no longer active"`).
//! - Summed `LlmUsage` across every turn in a pass (`a27-pass-usage-summed`).
//! - Sanitized provider error text (`a27-provider-error-text`) with zero raw body leakage.
//! - Transient provider retries (up to 3, clamped 10 s) and Gemini corrupted thought signature polish retry.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use ow_ai::agents::{
    InstalledAgentRunner, McpServerConfig, PASS_CLOSING, PassRequest, tool_contract,
};
use ow_ai::error::{AiError, CancelToken};
use ow_ai::llm::catalog::model_spec;
use ow_ai::llm::client::TextLlmClient;
use ow_ai::llm::errors::CORRUPTED_SIGNATURE_SENTENCE;
use ow_ai::llm::profiles::TextLlmProfile;
use ow_ai::llm::protocol::{GenerateRequest, LlmUsage, StreamDelta, StreamEvent, StreamOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use uuid::Uuid;

use crate::agent::charter::{
    ActivityTick, ReportView, build_checkpoint_prompt, build_consolidation_prompt,
    build_polish_prompt, copilot_system_prompt,
};
use crate::agent::tools::{
    MEETING_TOOL_NAMES, MeetingToolHost, mcp_meeting_tool_definitions, meeting_function_tools,
    noop_function_tool,
};
use crate::error::MeetingResult;
use crate::state::{MeetingState, StoredSegment};
use crate::web::auth::constant_time_eq;

/// Maximum tool-call rounds inside a single checkpoint or consolidation pass.
pub const MAX_TOOL_ROUNDS: usize = 16;
/// Maximum retries on transient provider errors (429, 5xx, dropped stream).
pub const MAX_PROVIDER_RETRIES: usize = 3;
/// Maximum retry backoff delay (seconds).
pub const MAX_RETRY_DELAY_S: f64 = 10.0;

/// Per-pass wall-clock and stall timeouts (`a26-native-agent-loop`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PassBudgets {
    pub live_wall_s: f64,
    pub live_stall_s: f64,
    pub polish_wall_s: f64,
    pub consolidation_wall_s: f64,
    pub consolidation_stall_s: f64,
}

impl Default for PassBudgets {
    fn default() -> Self {
        Self {
            live_wall_s: 60.0,
            live_stall_s: 45.0,
            polish_wall_s: 180.0,
            consolidation_wall_s: 900.0,
            consolidation_stall_s: 300.0,
        }
    }
}

/// Payload for one agent pass (live checkpoint, note adjustment, polish block, or consolidation).
#[derive(Debug, Clone)]
pub struct CheckpointPayload {
    pub request_id: String,
    pub state_snapshot: MeetingState,
    pub new_segments: Vec<StoredSegment>,
    pub is_polish: bool,
    pub is_consolidation: bool,
    pub is_note_taker: bool,
    pub note_adjustment: Option<String>,
    pub report_views: Vec<ReportView>,
}

/// Result returned by a single meeting agent pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPassResult {
    pub ok: bool,
    pub text: String,
    pub error: Option<String>,
    pub canceled: bool,
    pub tool_calls: usize,
    pub turns: usize,
    pub usage: LlmUsage,
}

impl AgentPassResult {
    #[must_use]
    pub fn failure(error: impl Into<String>, canceled: bool, usage: LlmUsage) -> Self {
        Self {
            ok: false,
            text: String::new(),
            error: Some(error.into()),
            canceled,
            tool_calls: 0,
            turns: 0,
            usage,
        }
    }
}

/// Unified async interface implemented by [`NativeAgentCore`] and [`InstalledAgentCore`].
#[async_trait]
pub trait MeetingAgentCore: Send + Sync {
    /// Validate credentials/setup and mark the core ready.
    async fn initialize(&self) -> MeetingResult<()>;

    /// Probe whether the configured model/provider supports function tool calls (`noop`).
    async fn probe_tools(&self) -> MeetingResult<bool>;

    /// Execute one checkpoint, polish, or consolidation pass against `tool_host`.
    async fn run_pass(
        &self,
        payload: CheckpointPayload,
        tool_host: Arc<dyn MeetingToolHost>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> AgentPassResult;

    /// Cancel the running pass and every pass queued behind it via generation bump (`a27-cancel-every-pass`).
    fn cancel(&self);

    /// Shut down the core cleanly.
    fn shutdown(&self);

    /// Returns `true` while the core is initialized and online.
    fn is_online(&self) -> bool;

    /// Cumulative token usage summed across every model turn made by this core.
    fn total_usage(&self) -> LlmUsage;
}

/// Configuration for [`NativeAgentCore`].
#[derive(Debug, Clone)]
pub struct NativeAgentConfig {
    pub profile: TextLlmProfile,
    pub api_key: String,
    pub model: String,
    pub reasoning_level: Option<String>,
    pub budgets: PassBudgets,
}

/// Native in-process Rust Meeting Agent core backed by `ow_ai::llm::TextLlmClient`.
pub struct NativeAgentCore {
    client: Arc<dyn TextLlmClient>,
    config: NativeAgentConfig,
    pass_mutex: AsyncMutex<()>,
    cancel_gen: AtomicU64,
    active_cancel: Mutex<Option<CancelToken>>,
    online: AtomicBool,
    total_usage: Mutex<LlmUsage>,
}

impl NativeAgentCore {
    #[must_use]
    pub fn new(client: Arc<dyn TextLlmClient>, config: NativeAgentConfig) -> Self {
        Self {
            client,
            config,
            pass_mutex: AsyncMutex::new(()),
            cancel_gen: AtomicU64::new(0),
            active_cancel: Mutex::new(None),
            online: AtomicBool::new(false),
            total_usage: Mutex::new(LlmUsage::default()),
        }
    }

    fn resolve_budget(&self, payload: &CheckpointPayload) -> (Duration, Duration) {
        if payload.is_consolidation {
            (
                Duration::from_secs_f64(self.config.budgets.consolidation_wall_s.max(0.05)),
                Duration::from_secs_f64(self.config.budgets.consolidation_stall_s.max(0.05)),
            )
        } else if payload.is_polish {
            (
                Duration::from_secs_f64(self.config.budgets.polish_wall_s.max(0.05)),
                Duration::from_secs_f64(self.config.budgets.polish_wall_s.max(0.05)),
            )
        } else {
            (
                Duration::from_secs_f64(self.config.budgets.live_wall_s.max(0.05)),
                Duration::from_secs_f64(self.config.budgets.live_stall_s.max(0.05)),
            )
        }
    }

    fn effective_max_tokens(&self) -> i64 {
        model_spec(&self.config.profile, &self.config.model)
            .ok()
            .map(|s| s.max_output_tokens)
            .filter(|&n| n > 0)
            .unwrap_or(16_384)
    }

    fn effective_reasoning(&self) -> Option<String> {
        if let Some(level) = &self.config.reasoning_level
            && !level.trim().is_empty()
            && level != "off"
        {
            return Some(level.clone());
        }
        let supports = model_spec(&self.config.profile, &self.config.model)
            .map(|s| s.reasoning)
            .unwrap_or(false);
        if supports {
            Some("medium".to_owned())
        } else {
            None
        }
    }

    fn record_usage(&self, turn_usage: &LlmUsage) {
        if let Ok(mut total) = self.total_usage.lock() {
            total.merge(turn_usage);
        }
    }

    /// Run one streaming model turn with transient retries (`MAX_PROVIDER_RETRIES`).
    async fn run_model_turn(
        &self,
        messages: &[Value],
        tools: &[Value],
        cancel: &CancelToken,
        wall_deadline: Instant,
        stall_budget: Duration,
        on_activity: &Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> Result<ow_ai::llm::protocol::TextResult, AiError> {
        let mut attempt = 0usize;
        let max_tokens = self.effective_max_tokens();
        let reasoning_level = self.effective_reasoning();

        loop {
            cancel.check()?;
            let now = Instant::now();
            if now >= wall_deadline {
                return Err(AiError::Stream {
                    message: format!(
                        "Agent pass timed out after {:.0}s",
                        self.config.budgets.live_wall_s
                    ),
                    status: None,
                    transient: false,
                    retry_after_s: None,
                    output_seen: false,
                    provider_message: String::new(),
                });
            }
            let remaining = wall_deadline.saturating_duration_since(now);
            let turn_timeout = remaining.min(stall_budget);

            let mut opts = Map::new();
            opts.insert("max_tokens".to_owned(), json!(max_tokens));
            opts.insert("timeout_s".to_owned(), json!(turn_timeout.as_secs_f64()));

            let req = GenerateRequest {
                model: self.config.model.clone(),
                messages: messages.to_vec(),
                tools: Some(tools.to_vec()),
                cancel: cancel.clone(),
                session_id: None,
                reasoning_level: reasoning_level.clone(),
                options: Value::Object(opts),
            };

            let last_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(5)));
            let cb_ref = on_activity.clone();
            let last_emit_clone = Arc::clone(&last_emit);
            let mut on_delta = move |ev: StreamEvent| {
                let Some(cb) = &cb_ref else {
                    return;
                };
                // 2-second delta throttle matching `A27-21`.
                let should_emit = match ev.kind {
                    StreamDelta::ThinkingStart | StreamDelta::ToolCallStart => true,
                    StreamDelta::ThinkingDelta | StreamDelta::TextDelta => {
                        if let Ok(mut guard) = last_emit_clone.lock() {
                            if guard.elapsed() >= Duration::from_secs(2) {
                                *guard = Instant::now();
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if should_emit {
                    let tick = match ev.kind {
                        StreamDelta::ThinkingStart | StreamDelta::ThinkingDelta => {
                            ActivityTick::thinking()
                        }
                        StreamDelta::ToolCallStart => ActivityTick::tool(&ev.tool_name),
                        _ => ActivityTick::writing(),
                    };
                    cb(tick);
                }
            };

            let turn_fut = self.client.stream_with_tools(
                &self.config.profile,
                &self.config.api_key,
                req,
                StreamOptions {
                    settle_length_stop: false,
                },
                &mut on_delta,
            );

            let res = match tokio::time::timeout(turn_timeout, turn_fut).await {
                Ok(r) => r,
                Err(_) => {
                    cancel.cancel();
                    if Instant::now() >= wall_deadline {
                        return Err(AiError::Stream {
                            message: "Agent pass timed out".to_owned(),
                            status: None,
                            transient: false,
                            retry_after_s: None,
                            output_seen: false,
                            provider_message: String::new(),
                        });
                    }
                    return Err(AiError::Stream {
                        message: format!(
                            "Agent pass stalled after {:.0}s without agent progress",
                            stall_budget.as_secs_f64()
                        ),
                        status: None,
                        transient: false,
                        retry_after_s: None,
                        output_seen: false,
                        provider_message: String::new(),
                    });
                }
            };

            match res {
                Ok(text_result) => return Ok(text_result),
                Err(AiError::Canceled) => return Err(AiError::Canceled),
                Err(AiError::Stream {
                    transient: true,
                    output_seen: false,
                    retry_after_s,
                    message,
                    status,
                    provider_message,
                }) if attempt < MAX_PROVIDER_RETRIES => {
                    attempt += 1;
                    let delay_s = retry_after_s
                        .unwrap_or_else(|| 0.25 * (1u64 << attempt) as f64)
                        .clamp(0.01, MAX_RETRY_DELAY_S);
                    let sleep_dur = Duration::from_secs_f64(delay_s)
                        .min(wall_deadline.saturating_duration_since(Instant::now()));
                    if sleep_dur.is_zero() {
                        return Err(AiError::Stream {
                            message,
                            status,
                            transient: true,
                            retry_after_s,
                            output_seen: false,
                            provider_message,
                        });
                    }
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(AiError::Canceled),
                        _ = tokio::time::sleep(sleep_dur) => {}
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
}

#[async_trait]
impl MeetingAgentCore for NativeAgentCore {
    async fn initialize(&self) -> MeetingResult<()> {
        if self.config.profile.requires_api_key() && self.config.api_key.trim().is_empty() {
            self.online.store(false, Ordering::Release);
            return Err(crate::error::MeetingError::Agent(format!(
                "No {} API key found; meeting agent offline",
                self.config.profile.name
            )));
        }
        self.online.store(true, Ordering::Release);
        Ok(())
    }

    async fn probe_tools(&self) -> MeetingResult<bool> {
        let cancel = CancelToken::new();
        let messages = vec![
            json!({ "role": "system", "content": "Call the noop tool immediately." }),
            json!({ "role": "user", "content": "Call the noop tool to confirm tool support." }),
        ];
        let tools = vec![noop_function_tool()];
        let deadline = Instant::now() + Duration::from_secs(15);
        let result = self
            .run_model_turn(
                &messages,
                &tools,
                &cancel,
                deadline,
                Duration::from_secs(15),
                &None,
            )
            .await?;
        if let Some(u) = &result.usage {
            self.record_usage(u);
        }
        Ok(result
            .tool_calls
            .iter()
            .any(|tc| tc.function.name == "noop"))
    }

    async fn run_pass(
        &self,
        payload: CheckpointPayload,
        tool_host: Arc<dyn MeetingToolHost>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> AgentPassResult {
        let entry_gen = self.cancel_gen.load(Ordering::Acquire);

        // Serialize passes per core; budget clocks start AFTER acquiring the mutex (`a27-queued-pass-budget`).
        let _guard = self.pass_mutex.lock().await;

        // If `cancel()` was called while this pass was queued, abort immediately without calling the provider.
        if self.cancel_gen.load(Ordering::Acquire) != entry_gen {
            tool_host.revoke();
            return AgentPassResult::failure("canceled", true, LlmUsage::default());
        }

        let (wall_budget, stall_budget) = self.resolve_budget(&payload);
        let wall_deadline = Instant::now() + wall_budget;
        let cancel = CancelToken::new();
        if let Ok(mut active) = self.active_cancel.lock() {
            *active = Some(cancel.clone());
        }

        let system_prompt = copilot_system_prompt(payload.is_note_taker);
        let user_prompt = if payload.is_consolidation {
            build_consolidation_prompt(
                &payload.state_snapshot,
                &payload.new_segments,
                &payload.report_views,
            )
        } else if payload.is_polish {
            build_polish_prompt(&payload.state_snapshot, &payload.new_segments)
        } else {
            build_checkpoint_prompt(
                &payload.state_snapshot,
                &payload.new_segments,
                payload.note_adjustment.as_deref(),
            )
        };

        let tools = meeting_function_tools();
        let mut messages = vec![
            json!({ "role": "system", "content": system_prompt }),
            json!({ "role": "user", "content": user_prompt }),
        ];

        let mut pass_usage = LlmUsage::default();
        let mut total_tool_calls = 0usize;
        let mut turns = 0usize;
        let mut final_text = String::new();
        let mut retried_corrupted_sig = false;

        let outcome = loop {
            if cancel.is_cancelled() || self.cancel_gen.load(Ordering::Acquire) != entry_gen {
                tool_host.revoke();
                break AgentPassResult::failure("canceled", true, pass_usage);
            }
            if Instant::now() >= wall_deadline {
                tool_host.revoke();
                break AgentPassResult::failure(
                    format!(
                        "Agent pass timed out after {:.0}s",
                        wall_budget.as_secs_f64()
                    ),
                    false,
                    pass_usage,
                );
            }
            if turns >= MAX_TOOL_ROUNDS {
                break AgentPassResult {
                    ok: true,
                    text: final_text,
                    error: None,
                    canceled: false,
                    tool_calls: total_tool_calls,
                    turns,
                    usage: pass_usage,
                };
            }

            let turn_res = self
                .run_model_turn(
                    &messages,
                    &tools,
                    &cancel,
                    wall_deadline,
                    stall_budget,
                    &on_activity,
                )
                .await;

            match turn_res {
                Err(AiError::Canceled) => {
                    tool_host.revoke();
                    break AgentPassResult::failure("canceled", true, pass_usage);
                }
                Err(err) => {
                    let msg = err.to_string();
                    // Polish retry on Gemini's corrupted thought signature (`A26-30`).
                    if payload.is_polish
                        && !retried_corrupted_sig
                        && msg.contains(CORRUPTED_SIGNATURE_SENTENCE)
                    {
                        retried_corrupted_sig = true;
                        messages.truncate(2);
                        continue;
                    }
                    tool_host.revoke();
                    let formatted = if msg.contains("timed out") && !msg.contains("after") {
                        format!(
                            "Agent pass timed out after {:.0}s",
                            wall_budget.as_secs_f64()
                        )
                    } else {
                        msg
                    };
                    break AgentPassResult::failure(formatted, false, pass_usage);
                }
                Ok(result) => {
                    turns += 1;
                    if let Some(u) = &result.usage {
                        pass_usage.merge(u);
                        self.record_usage(u);
                    }
                    if !result.text.trim().is_empty() {
                        final_text = result.text.clone();
                    }

                    if result.tool_calls.is_empty() {
                        if result.assistant_message.is_null() && final_text.is_empty() {
                            break AgentPassResult::failure(
                                "model produced no assistant message",
                                false,
                                pass_usage,
                            );
                        }
                        break AgentPassResult {
                            ok: true,
                            text: final_text,
                            error: None,
                            canceled: false,
                            tool_calls: total_tool_calls,
                            turns,
                            usage: pass_usage,
                        };
                    }

                    // Append assistant message with tool calls verbatim for provider replay.
                    messages.push(result.assistant_message.clone());

                    for tc in &result.tool_calls {
                        if cancel.is_cancelled()
                            || self.cancel_gen.load(Ordering::Acquire) != entry_gen
                        {
                            tool_host.revoke();
                            break;
                        }
                        if let Some(cb) = &on_activity {
                            cb(ActivityTick::tool(&tc.function.name));
                        }
                        let parsed_args: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        let tool_res = tool_host.execute_tool(&tc.function.name, &parsed_args);
                        total_tool_calls += 1;
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "name": tc.function.name,
                            "content": tool_res.payload.to_string(),
                        }));
                    }
                }
            }
        };

        if let Ok(mut active) = self.active_cancel.lock() {
            *active = None;
        }
        if outcome.ok
            && let Some(cb) = &on_activity
        {
            cb(ActivityTick::settled());
        }
        outcome
    }

    fn cancel(&self) {
        self.cancel_gen.fetch_add(1, Ordering::AcqRel);
        if let Ok(active) = self.active_cancel.lock()
            && let Some(tok) = active.as_ref()
        {
            tok.cancel();
        }
    }

    fn shutdown(&self) {
        self.online.store(false, Ordering::Release);
        self.cancel();
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    fn total_usage(&self) -> LlmUsage {
        self.total_usage
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Installed coding-agent core (`claude_code`, `codex`, `opencode_cli`) delegating
/// meeting passes to [`ow_ai::agents::InstalledAgentRunner`].
pub struct InstalledAgentCore {
    agent_id: String,
    model: String,
    effort: String,
    final_effort: String,
    runner: Arc<dyn InstalledAgentRunner>,
    pass_mutex: AsyncMutex<()>,
    cancel_gen: AtomicU64,
    active_cancel: Mutex<Option<CancelToken>>,
    online: AtomicBool,
    total_usage: Mutex<LlmUsage>,
}

impl InstalledAgentCore {
    /// Resolve the two saved preferences independently against this agent's model.
    #[must_use]
    pub fn for_meeting(
        agent_id: &str,
        model: &str,
        live: ow_core::settings::ReasoningEffort,
        final_report: ow_core::settings::ReasoningEffort,
        runner: Arc<dyn InstalledAgentRunner>,
    ) -> Self {
        use ow_ai::llm::{
            catalog::{agent_levels, effective_level},
            profiles::reasoning_effort_str,
        };
        let levels = agent_levels(agent_id, model);
        let resolve = |value| reasoning_effort_str(effective_level(value, &levels));
        let mut core = Self::new(agent_id, model, resolve(live), runner);
        core.final_effort = resolve(final_report).into();
        core
    }

    #[must_use]
    pub fn new(
        agent_id: impl Into<String>,
        model: impl Into<String>,
        effort: impl Into<String>,
        runner: Arc<dyn InstalledAgentRunner>,
    ) -> Self {
        let effort = effort.into();
        Self {
            agent_id: agent_id.into(),
            model: model.into(),
            final_effort: effort.clone(),
            effort,
            runner,
            pass_mutex: AsyncMutex::new(()),
            cancel_gen: AtomicU64::new(0),
            active_cancel: Mutex::new(None),
            online: AtomicBool::new(false),
            total_usage: Mutex::new(LlmUsage::default()),
        }
    }
}

#[async_trait]
impl MeetingAgentCore for InstalledAgentCore {
    async fn initialize(&self) -> MeetingResult<()> {
        let Some(agent) = self.runner.probe(&self.agent_id).await else {
            self.online.store(false, Ordering::Release);
            return Err(crate::error::MeetingError::Agent(format!(
                "Installed agent '{}' was not found.",
                self.agent_id
            )));
        };
        if !agent.usable() {
            self.online.store(false, Ordering::Release);
            let reason = if !agent.problem.is_empty() {
                agent.problem
            } else {
                format!("Installed agent '{}' is signed out.", self.agent_id)
            };
            return Err(crate::error::MeetingError::Agent(reason));
        }
        self.online.store(true, Ordering::Release);
        Ok(())
    }

    async fn probe_tools(&self) -> MeetingResult<bool> {
        Ok(self.is_online())
    }

    async fn run_pass(
        &self,
        payload: CheckpointPayload,
        tool_host: Arc<dyn MeetingToolHost>,
        on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> AgentPassResult {
        let entry_gen = self.cancel_gen.load(Ordering::Acquire);
        let _guard = self.pass_mutex.lock().await;
        if self.cancel_gen.load(Ordering::Acquire) != entry_gen {
            tool_host.revoke();
            return AgentPassResult::failure("canceled", true, LlmUsage::default());
        }

        let cancel = CancelToken::new();
        if let Ok(mut active) = self.active_cancel.lock() {
            *active = Some(cancel.clone());
        }
        if let Some(cb) = &on_activity {
            cb(ActivityTick::thinking());
        }

        let mcp_tools = mcp_meeting_tool_definitions();
        let prefix = match self.agent_id.as_str() {
            "claude_code" => "mcp__openwhisper__",
            "opencode_cli" => "openwhisper_",
            "codex" => "",
            _ => "mcp__openwhisper__",
        };
        let contract = tool_contract(&mcp_tools, &self.agent_id, prefix, PASS_CLOSING);
        let system_prompt = format!(
            "{}\n\n{contract}",
            copilot_system_prompt(payload.is_note_taker)
        );
        let user_prompt = if payload.is_consolidation {
            build_consolidation_prompt(
                &payload.state_snapshot,
                &payload.new_segments,
                &payload.report_views,
            )
        } else if payload.is_polish {
            build_polish_prompt(&payload.state_snapshot, &payload.new_segments)
        } else {
            build_checkpoint_prompt(
                &payload.state_snapshot,
                &payload.new_segments,
                payload.note_adjustment.as_deref(),
            )
        };

        let timeout_s = if payload.is_consolidation {
            900.0
        } else if payload.is_polish {
            180.0
        } else {
            90.0
        };

        // Spin up a per-pass ephemeral loopback HTTP JSON-RPC MCP server on `127.0.0.1:0`
        // backed by `tool_host` with a fresh bearer token.
        let mcp_server = spawn_ephemeral_mcp_server(
            Arc::clone(&tool_host),
            mcp_tools.clone(),
            on_activity.clone(),
        )
        .await;
        let mcp_config = mcp_server.as_ref().map(EphemeralMcpServer::config);

        let outcome = self
            .runner
            .run_pass_with_mcp(
                PassRequest {
                    agent_id: self.agent_id.clone(),
                    system_prompt,
                    user_prompt,
                    model: self.model.clone(),
                    effort: if payload.is_consolidation {
                        self.final_effort.clone()
                    } else {
                        self.effort.clone()
                    },
                    timeout_s,
                    cancel,
                    tools: mcp_tools,
                },
                mcp_config,
            )
            .await;

        let tool_calls = mcp_server
            .as_ref()
            .map_or(0, |srv| srv.tool_calls.load(Ordering::Acquire));

        // Always revoke `tool_host` and shut down the ephemeral MCP server when the pass finishes or cancels.
        tool_host.revoke();
        if let Some(srv) = mcp_server {
            srv.shutdown().await;
        }

        if let Ok(mut active) = self.active_cancel.lock() {
            *active = None;
        }

        let usage = LlmUsage::from_json(&outcome.usage).unwrap_or_default();
        if usage.total_tokens > 0
            && let Ok(mut total) = self.total_usage.lock()
        {
            total.merge(&usage);
        }

        if outcome.ok {
            if let Some(cb) = &on_activity {
                cb(ActivityTick::settled());
            }
            AgentPassResult {
                ok: true,
                text: outcome.text,
                error: None,
                canceled: false,
                tool_calls,
                turns: 1,
                usage,
            }
        } else {
            AgentPassResult::failure(outcome.error, outcome.canceled, usage)
        }
    }

    fn cancel(&self) {
        self.cancel_gen.fetch_add(1, Ordering::AcqRel);
        if let Ok(active) = self.active_cancel.lock()
            && let Some(tok) = active.as_ref()
        {
            tok.cancel();
        }
    }

    fn shutdown(&self) {
        self.online.store(false, Ordering::Release);
        self.cancel();
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    fn total_usage(&self) -> LlmUsage {
        self.total_usage
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

// ============================================================================
// Ephemeral Loopback HTTP JSON-RPC MCP Server for InstalledAgentCore
// ============================================================================

const MAX_MCP_BODY_BYTES: usize = 4 * 1024 * 1024;
const SUPPORTED_MCP_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

struct EphemeralMcpState {
    token: String,
    tools: Vec<Value>,
    tool_host: Arc<dyn MeetingToolHost>,
    tool_calls: Arc<AtomicUsize>,
    on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
}

pub(crate) struct EphemeralMcpServer {
    url: String,
    token: String,
    tool_calls: Arc<AtomicUsize>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl EphemeralMcpServer {
    pub(crate) fn config(&self) -> McpServerConfig {
        McpServerConfig {
            url: self.url.clone(),
            bearer_token: Some(self.token.clone()),
        }
    }
    pub(crate) async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut self.task).await;
    }
}

impl Drop for EphemeralMcpServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

pub(crate) async fn spawn_ephemeral_mcp_server(
    tool_host: Arc<dyn MeetingToolHost>,
    tools: Vec<Value>,
    on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
) -> Option<EphemeralMcpServer> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
    let addr = listener.local_addr().ok()?;
    let token = Uuid::new_v4().simple().to_string();
    let tool_calls = Arc::new(AtomicUsize::new(0));
    let state = Arc::new(EphemeralMcpState {
        token: token.clone(),
        tools,
        tool_host,
        tool_calls: Arc::clone(&tool_calls),
        on_activity,
    });
    let app = Router::new()
        .route("/mcp/{token}", post(handle_ephemeral_mcp))
        .with_state(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    Some(EphemeralMcpServer {
        url: format!("http://127.0.0.1:{}/mcp/{token}", addr.port()),
        token,
        tool_calls,
        shutdown_tx: Some(shutdown_tx),
        task,
    })
}

async fn handle_ephemeral_mcp(
    State(st): State<Arc<EphemeralMcpState>>,
    AxumPath(path_token): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Reject cross-origin browser requests (`loopback_mcp.py`).
    if let Some(origin) = headers.get(header::ORIGIN)
        && origin.to_str().is_ok_and(|s| !s.is_empty())
    {
        return (StatusCode::FORBIDDEN, "Origin header not allowed").into_response();
    }

    // Strict constant-time path token + Bearer Authorization check.
    let expected_auth = format!("Bearer {}", st.token);
    let presented_auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_eq(path_token.as_bytes(), st.token.as_bytes())
        || !constant_time_eq(presented_auth.as_bytes(), expected_auth.as_bytes())
    {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }

    if body.len() > MAX_MCP_BODY_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response();
    }

    let raw_bytes = body.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&body);
    let parsed: Value = match serde_json::from_slice(raw_bytes) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "Parse error" }
                })
                .to_string(),
            )
                .into_response();
        }
    };

    match parsed {
        Value::Object(obj) => match dispatch_mcp_rpc(&st, &obj) {
            Some(resp) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                resp.to_string(),
            )
                .into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
        Value::Array(items) => {
            if items.is_empty() {
                return (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32600, "message": "Invalid Request" }
                    })
                    .to_string(),
                )
                    .into_response();
            }
            let mut responses = Vec::new();
            for item in items {
                match item {
                    Value::Object(obj) => {
                        if let Some(r) = dispatch_mcp_rpc(&st, &obj) {
                            responses.push(r);
                        }
                    }
                    _ => responses.push(json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32600, "message": "Invalid Request" }
                    })),
                }
            }
            if responses.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    Value::Array(responses).to_string(),
                )
                    .into_response()
            }
        }
        _ => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32600, "message": "Invalid Request" }
            })
            .to_string(),
        )
            .into_response(),
    }
}

fn dispatch_mcp_rpc(st: &EphemeralMcpState, msg: &Map<String, Value>) -> Option<Value> {
    let id = msg.get("id").cloned();
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": { "code": -32600, "message": "Invalid Request" }
        }));
    };

    // Notifications (no `id` key at all) do not produce a JSON-RPC response body.
    if id.is_none() && method.starts_with("notifications/") {
        return None;
    }
    let resp_id = id.unwrap_or(Value::Null);
    let params = msg.get("params");

    match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            let negotiated = if SUPPORTED_MCP_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                SUPPORTED_MCP_PROTOCOL_VERSIONS[0]
            };
            Some(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": negotiated,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "openwhisper", "version": "1.0.0" }
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": { "tools": st.tools }
        })),
        "tools/call" => {
            let Some(tool_name) = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "error": { "code": -32602, "message": "Invalid params: missing tool name" }
                }));
            };
            if !MEETING_TOOL_NAMES.contains(&tool_name) && tool_name != "noop" {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": json!({ "ok": false, "error": format!("Unknown tool: {tool_name}") }).to_string()
                        }],
                        "isError": true
                    }
                }));
            }
            let args = params
                .and_then(|p| p.get("arguments"))
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));

            if let Some(cb) = &st.on_activity {
                cb(ActivityTick::tool(tool_name));
            }
            // `tool_host.execute_tool` checks `writes_allowed()` on every call (`a29-revoked-agent-reads`).
            let res = st.tool_host.execute_tool(tool_name, &args);
            st.tool_calls.fetch_add(1, Ordering::AcqRel);
            Some(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "content": [{ "type": "text", "text": res.payload.to_string() }],
                    "isError": !res.ok
                }
            }))
        }
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ow_ai::agents::{AgentModel, InstalledAgent, PassOutcome};

    use crate::agent::tools::{
        DisabledReadSources, REQUEST_INACTIVE_MESSAGE, REVOKED_AGENT_SOURCES_MESSAGE, StoreToolHost,
    };
    use crate::state::MeetingStateStore;

    struct McpCallingRunner {
        tool_host: Arc<dyn MeetingToolHost>,
        post_pass_url: Mutex<Option<(String, String)>>,
    }

    #[async_trait]
    impl InstalledAgentRunner for McpCallingRunner {
        async fn probe(&self, agent_id: &str) -> Option<InstalledAgent> {
            Some(InstalledAgent {
                id: agent_id.to_owned(),
                path: std::path::PathBuf::from("claude"),
                version: "2.1.5".to_owned(),
                account: "Pro".to_owned(),
                signed_in: Some(true),
                problem: String::new(),
            })
        }

        async fn list_models(&self, _agent_id: &str) -> Vec<AgentModel> {
            Vec::new()
        }

        async fn run_pass(&self, _request: PassRequest) -> PassOutcome {
            PassOutcome {
                ok: false,
                text: String::new(),
                error: "expected run_pass_with_mcp".to_owned(),
                usage: json!({}),
                canceled: false,
            }
        }

        async fn run_pass_with_mcp(
            &self,
            _request: PassRequest,
            mcp: Option<McpServerConfig>,
        ) -> PassOutcome {
            let cfg = mcp.expect("ephemeral MCP server config must be passed");
            let token = cfg.bearer_token.clone().expect("bearer token");
            *self.post_pass_url.lock().unwrap() = Some((cfg.url.clone(), token.clone()));

            let url = cfg.url.clone();
            let host_to_revoke = Arc::clone(&self.tool_host);

            let res: Result<(), String> = tokio::task::spawn_blocking(move || {
                let client = reqwest::blocking::Client::new();

                // 1. Wrong bearer token rejected with 401
                let unauth = client
                    .post(&url)
                    .header("Authorization", "Bearer wrong")
                    .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
                    .send()
                    .map_err(|e| e.to_string())?;
                assert_eq!(unauth.status().as_u16(), 401);

                // 2. initialize + tools/list succeed
                let init: Value = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}))
                    .send()
                    .map_err(|e| e.to_string())?
                    .json()
                    .map_err(|e| e.to_string())?;
                assert_eq!(init["result"]["protocolVersion"], "2025-06-18");

                let listed: Value = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
                    .send()
                    .map_err(|e| e.to_string())?
                    .json()
                    .map_err(|e| e.to_string())?;
                assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 5);

                // 3. tools/call applies patch_state to the MeetingStateStore
                let called: Value = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {
                            "name": "patch_state",
                            "arguments": {
                                "ops": [{
                                    "op": "set_topic",
                                    "text": "Q4 Roadmap",
                                    "evidence": ["sg_1"]
                                }]
                            }
                        }
                    }))
                    .send()
                    .map_err(|e| e.to_string())?
                    .json()
                    .map_err(|e| e.to_string())?;
                assert_eq!(called["result"]["isError"], false);

                // 4. Revoking tool_host mid-pass denies BOTH write tools and read tools (`a29-revoked-agent-reads`)
                host_to_revoke.revoke();
                let revoked_read: Value = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&json!({
                        "jsonrpc": "2.0",
                        "id": 4,
                        "method": "tools/call",
                        "params": {
                            "name": "search_past_meetings",
                            "arguments": { "query": "roadmap" }
                        }
                    }))
                    .send()
                    .map_err(|e| e.to_string())?
                    .json()
                    .map_err(|e| e.to_string())?;
                assert_eq!(revoked_read["result"]["isError"], true);
                let read_text = revoked_read["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap();
                assert!(read_text.contains(REVOKED_AGENT_SOURCES_MESSAGE));

                let revoked_write: Value = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&json!({
                        "jsonrpc": "2.0",
                        "id": 5,
                        "method": "tools/call",
                        "params": {
                            "name": "patch_state",
                            "arguments": { "ops": [] }
                        }
                    }))
                    .send()
                    .map_err(|e| e.to_string())?
                    .json()
                    .map_err(|e| e.to_string())?;
                assert_eq!(revoked_write["result"]["isError"], true);
                let write_text = revoked_write["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap();
                assert!(write_text.contains(REQUEST_INACTIVE_MESSAGE));
                Ok(())
            })
            .await
            .unwrap();

            assert!(res.is_ok(), "MCP client check failed: {res:?}");
            PassOutcome {
                ok: true,
                text: "Done over MCP.".to_owned(),
                error: String::new(),
                usage: json!({ "input_tokens": 50, "output_tokens": 10, "total_tokens": 60 }),
                canceled: false,
            }
        }
    }

    #[tokio::test]
    async fn installed_agent_core_serves_ephemeral_loopback_mcp_and_shuts_down_cleanly() {
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("m_mcp", "MCP Test"),
            None,
        ));
        store
            .append_segments(vec![StoredSegment {
                id: "sg_1".to_owned(),
                seq: 1,
                start_s: 0.0,
                end_s: 2.0,
                text: "Let's cover the Q4 roadmap.".to_owned(),
                channel: "mic".to_owned(),
                speaker_participant_id: None,
                speaker_label: Some("Me".to_owned()),
                speaker_pinned: false,
                speaker_source: "channel".to_owned(),
            }])
            .unwrap();

        let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "installed_agent",
            Arc::new(DisabledReadSources),
        ));
        let runner = Arc::new(McpCallingRunner {
            tool_host: Arc::clone(&host),
            post_pass_url: Mutex::new(None),
        });
        let core = InstalledAgentCore::new("claude_code", "haiku", "low", runner.clone());
        core.initialize().await.expect("init");

        let ticks = Arc::new(Mutex::new(Vec::<ActivityTick>::new()));
        let ticks_cb = Arc::clone(&ticks);
        let result = core
            .run_pass(
                CheckpointPayload {
                    request_id: "req_1".to_owned(),
                    state_snapshot: store.snapshot(),
                    new_segments: store.segments(),
                    is_polish: false,
                    is_consolidation: false,
                    is_note_taker: false,
                    note_adjustment: None,
                    report_views: Vec::new(),
                },
                Arc::clone(&host),
                Some(Arc::new(move |t| ticks_cb.lock().unwrap().push(t))),
            )
            .await;

        assert!(result.ok);
        assert_eq!(result.tool_calls, 3);
        assert_eq!(result.usage.total_tokens, 60);
        assert_eq!(store.snapshot().topic, "Q4 Roadmap");
        assert!(!host.writes_allowed(), "host must be revoked after pass");
        assert!(
            ticks.lock().unwrap().iter().any(|t| t.kind == "tool"),
            "tool activity tick should be emitted"
        );

        // Server must be shut down after the pass completes.
        let (url, token) = runner.post_pass_url.lock().unwrap().clone().unwrap();
        let after = tokio::task::spawn_blocking(move || {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_millis(500))
                .build()
                .unwrap()
                .post(&url)
                .header("Authorization", format!("Bearer {token}"))
                .json(&json!({"jsonrpc":"2.0","id":9,"method":"ping"}))
                .send()
        })
        .await
        .unwrap();
        assert!(after.is_err(), "ephemeral MCP server must be shut down");
    }
}
