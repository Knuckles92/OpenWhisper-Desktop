//! HTTP and program text filters plus API filter leases (`services/automation/filters.py`).
//!
//! Filters transform dictated text at `before_cleanup` or `after_cleanup`. Failures or timeouts
//! preserve the original text and emit `AppEvent::FilterFailed` without logging text.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_core::{AppEvent, AppSettings, EventAppInfo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};
use crate::hooks::event_bus::EventBus;
use crate::hooks::models::{
    FILTER_TIMEOUT_MAX_MS, FILTER_TIMEOUT_MIN_MS, FilterKind, FilterStage, TextFilterConfig,
    load_text_filters, url_is_private, validate_url,
};
use crate::hooks::programs::{ProgramLauncher, ProgramSpec, process_child_env};
use crate::hooks::webhooks::{CONTENT_TYPE_JSON, HttpRequest, HttpTransport};
use crate::permissions::{Permission, is_granted};
use crate::plugins::{Plugin, PluginEngine};

/// Lease lifetime in seconds (renew within 60 s).
pub const LEASE_TTL_SECS: f64 = 60.0;
/// Maximum simultaneous live API filter leases.
pub const MAX_LEASES: usize = 10;
/// Combined wall-clock budget for all filters in one stage.
pub const STAGE_BUDGET_SECS: f64 = 3.0;
/// Minimum remaining budget required to start the next filter.
pub const MIN_SLICE_SECS: f64 = 0.05;
/// Maximum reply size read from an HTTP filter (1 MiB).
pub const MAX_FILTER_REPLY_BYTES: usize = 1024 * 1024;
/// Request payload version (`v: 1`).
pub const FILTER_REQUEST_VERSION: u32 = 1;
/// Job modes eligible for text filtering (never Command Mode, transforms, or files).
pub const FILTERABLE_MODES: &[&str] = &["dictation", "action"];

/// A live text filter leased over the Live API (`POST /v1/filters`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct FilterLease {
    pub id: String,
    pub url: String,
    pub stage: FilterStage,
    pub timeout_ms: u32,
    pub modes: Vec<String>,
    pub expires_at: f64,
    pub ttl_s: f64,
}

struct StoredLease {
    lease: FilterLease,
    deadline: Instant,
    order: u64,
}

/// Thread-safe registry of live API filter leases with monotonic expiration.
#[derive(Clone)]
pub struct FilterLeaseRegistry {
    inner: Arc<Mutex<LeaseState>>,
    ttl: Duration,
    listener: Option<Uuid>,
}

struct LeaseState {
    leases: HashMap<String, StoredLease>,
    next_order: u64,
    active_listener: Option<Uuid>,
}

impl std::fmt::Debug for FilterLeaseRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilterLeaseRegistry")
            .field("active_count", &self.list_leases().len())
            .finish()
    }
}

impl Default for FilterLeaseRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FilterLeaseRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::with_ttl(Duration::from_secs_f64(LEASE_TTL_SECS))
    }

    /// Create a registry with a custom lease TTL (useful for expiration tests).
    #[must_use]
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LeaseState {
                leases: HashMap::new(),
                next_order: 0,
                active_listener: None,
            })),
            ttl,
            listener: None,
        }
    }

    /// Scope API writes to one listener. The desktop pipeline keeps reading the shared registry.
    #[must_use]
    pub fn for_listener(&self) -> Self {
        let listener = Some(Uuid::new_v4());
        let mut state = self.inner.lock().expect("filter lease lock poisoned");
        state.leases.clear();
        state.active_listener = listener;
        Self {
            listener,
            ..self.clone()
        }
    }

    /// Invalidate pending registration requests too, even when shutdown races a restart.
    pub fn close_listener(&self) {
        let mut state = self.inner.lock().expect("filter lease lock poisoned");
        if self.listener.is_some() && state.active_listener == self.listener {
            state.active_listener = None;
            state.leases.clear();
        }
    }

    /// Lease a loopback HTTP text filter.
    pub fn register_lease(
        &self,
        raw_url: &str,
        stage: FilterStage,
        timeout_ms: u32,
        modes: Option<Vec<String>>,
    ) -> AutomationResult<FilterLease> {
        let trimmed = raw_url.trim();
        let parsed = validate_url(trimmed)?;
        if !is_strict_lease_loopback(&parsed) {
            return Err(AutomationError::validation(
                "A filter added over the API must listen on this computer (127.0.0.1, ::1 or localhost).",
            ));
        }
        if !(FILTER_TIMEOUT_MIN_MS..=FILTER_TIMEOUT_MAX_MS).contains(&timeout_ms) {
            return Err(AutomationError::validation(format!(
                "Use a timeout_ms from {FILTER_TIMEOUT_MIN_MS} to {FILTER_TIMEOUT_MAX_MS}."
            )));
        }
        let cleaned_modes = validate_lease_modes(modes)?;

        let mut guard = self.inner.lock().expect("filter lease lock poisoned");
        if self.listener != guard.active_listener {
            return Err(AutomationError::validation(
                "The live API listener stopped.",
            ));
        }
        purge_expired(&mut guard);
        if guard.leases.len() >= MAX_LEASES {
            return Err(AutomationError::validation(format!(
                "{MAX_LEASES} filters are already registered. Remove one first."
            )));
        }
        let now_unix = Utc::now().timestamp_millis() as f64 / 1000.0;
        let ttl_s = self.ttl.as_secs_f64();
        let id = format!("flt_{}", &Uuid::new_v4().simple().to_string()[..16]);
        let lease = FilterLease {
            id: id.clone(),
            url: trimmed.to_owned(),
            stage,
            timeout_ms,
            modes: cleaned_modes,
            expires_at: now_unix + ttl_s,
            ttl_s,
        };
        guard.next_order += 1;
        let order = guard.next_order;
        guard.leases.insert(
            id,
            StoredLease {
                lease: lease.clone(),
                deadline: Instant::now() + self.ttl,
                order,
            },
        );
        Ok(lease)
    }

    /// Extend an existing live lease by another TTL window.
    pub fn renew_lease(&self, lease_id: &str) -> AutomationResult<FilterLease> {
        let mut guard = self.inner.lock().expect("filter lease lock poisoned");
        if self.listener != guard.active_listener {
            return Err(AutomationError::validation(
                "The live API listener stopped.",
            ));
        }
        purge_expired(&mut guard);
        let Some(stored) = guard.leases.get_mut(lease_id) else {
            return Err(AutomationError::not_found(
                "That filter lease has expired. Create a new one.",
            ));
        };
        let now_unix = Utc::now().timestamp_millis() as f64 / 1000.0;
        let ttl_s = self.ttl.as_secs_f64();
        stored.lease.expires_at = now_unix + ttl_s;
        stored.lease.ttl_s = ttl_s;
        stored.deadline = Instant::now() + self.ttl;
        Ok(stored.lease.clone())
    }

    /// Drop a single lease; returns `true` if it was live.
    pub fn drop_lease(&self, lease_id: &str) -> bool {
        let mut guard = self.inner.lock().expect("filter lease lock poisoned");
        if self.listener != guard.active_listener {
            return false;
        }
        purge_expired(&mut guard);
        guard.leases.remove(lease_id).is_some()
    }

    /// Drop all active leases; returns how many were live.
    pub fn drop_all_leases(&self) -> usize {
        let mut guard = self.inner.lock().expect("filter lease lock poisoned");
        purge_expired(&mut guard);
        let count = guard.leases.len();
        guard.leases.clear();
        count
    }

    /// List all currently live leases in registration order (oldest first).
    #[must_use]
    pub fn list_leases(&self) -> Vec<FilterLease> {
        let mut guard = self.inner.lock().expect("filter lease lock poisoned");
        purge_expired(&mut guard);
        let mut items: Vec<&StoredLease> = guard.leases.values().collect();
        items.sort_by_key(|s| s.order);
        items.into_iter().map(|s| s.lease.clone()).collect()
    }
}

fn purge_expired(state: &mut LeaseState) {
    let now = Instant::now();
    state.leases.retain(|_, stored| stored.deadline > now);
}

fn is_strict_lease_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let clean = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    matches!(clean.as_str(), "127.0.0.1" | "::1" | "localhost")
}

fn validate_lease_modes(modes: Option<Vec<String>>) -> AutomationResult<Vec<String>> {
    let Some(raw) = modes else {
        return Ok(FILTERABLE_MODES.iter().map(|s| (*s).to_owned()).collect());
    };
    let mut cleaned = Vec::new();
    for item in raw {
        if !FILTERABLE_MODES.contains(&item.as_str()) {
            return Err(AutomationError::validation(
                "Give modes as a list: dictation, action or both.",
            ));
        }
        if !cleaned.contains(&item) {
            cleaned.push(item);
        }
    }
    if cleaned.is_empty() {
        return Err(AutomationError::validation(
            "Give modes as a list: dictation, action or both.",
        ));
    }
    Ok(cleaned)
}

/// Outcome of running a text filter stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterOutcome {
    pub text: String,
    pub canceled: bool,
    pub changed: bool,
    /// `true` when an API-leased filter modified the text (marks words as program-modified).
    pub program_changed: bool,
}

impl FilterOutcome {
    fn unchanged(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            canceled: false,
            changed: false,
            program_changed: false,
        }
    }
}

/// A single job's time spent running filters. Voice routing between the
/// saved and leased passes does not consume any of the stage's budget.
#[derive(Debug, Clone, Copy)]
pub struct FilterStageRun {
    stage: FilterStage,
    spent: Duration,
}

impl FilterStageRun {
    #[must_use]
    pub fn new(stage: FilterStage) -> Self {
        Self {
            stage,
            spent: Duration::ZERO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSet {
    Saved,
    /// Plugins and filters leased over the live API.
    Leased,
    All,
}

/// Metadata supplied to every filter in a stage.
#[derive(Debug, Clone, Default)]
pub struct FilterContext {
    pub job_id: String,
    pub mode: String,
    pub action_id: Option<String>,
    pub language: Option<String>,
    pub app: Option<EventAppInfo>,
}

/// Interpreted verdict returned by a text filter response (`services/automation/filters.py`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterVerdict {
    Keep,
    Replace(String),
    Cancel,
    Failed(String),
}

/// Interpret raw stdout/HTTP response bytes from a text filter.
#[must_use]
pub fn interpret_filter_reply(raw: &[u8]) -> FilterVerdict {
    let raw_no_bom = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    if raw_no_bom.iter().all(u8::is_ascii_whitespace) {
        return FilterVerdict::Keep;
    }
    let Ok(text) = std::str::from_utf8(raw_no_bom) else {
        return FilterVerdict::Failed("The reply wasn't JSON".to_owned());
    };
    let Ok(reply) = serde_json::from_str::<Value>(text) else {
        return FilterVerdict::Failed("The reply wasn't JSON".to_owned());
    };
    let Some(obj) = reply.as_object() else {
        return FilterVerdict::Failed("The reply wasn't a JSON object".to_owned());
    };
    if let Some(cancel_val) = obj.get("cancel") {
        let Some(cancel) = cancel_val.as_bool() else {
            return FilterVerdict::Failed("\"cancel\" wasn't true or false".to_owned());
        };
        if cancel {
            return FilterVerdict::Cancel;
        }
    }
    let Some(text_val) = obj.get("text") else {
        return FilterVerdict::Keep;
    };
    let Some(new_text) = text_val.as_str() else {
        return FilterVerdict::Failed("\"text\" wasn't a string".to_owned());
    };
    FilterVerdict::Replace(new_text.to_owned())
}

struct FilterStep {
    id: String,
    name: String,
    kind: FilterKind,
    url: String,
    program: String,
    args: Vec<String>,
    timeout_s: f64,
    /// Whether its edits count as words from a program, not from the user's own filters.
    leased: bool,
    plugin: Option<Plugin>,
}

/// Pipeline that executes saved and leased text filters within a stage time budget.
pub struct TextFilterPipeline {
    transport: Arc<dyn HttpTransport>,
    launcher: Arc<dyn ProgramLauncher>,
    leases: FilterLeaseRegistry,
    bus: EventBus,
    plugins: Option<Arc<PluginEngine>>,
    stage_budget: Duration,
}

impl TextFilterPipeline {
    #[must_use]
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        launcher: Arc<dyn ProgramLauncher>,
        leases: FilterLeaseRegistry,
        bus: EventBus,
    ) -> Self {
        Self {
            transport,
            launcher,
            leases,
            bus,
            plugins: None,
            stage_budget: Duration::from_secs_f64(STAGE_BUDGET_SECS),
        }
    }

    /// Run the user's plugins too, after saved filters and before leased ones.
    #[must_use]
    pub fn with_plugins(mut self, plugins: Arc<PluginEngine>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    #[must_use]
    pub fn with_stage_budget(mut self, budget: Duration) -> Self {
        self.stage_budget = budget;
        self
    }

    /// Run both saved filters and active API leases for `stage`.
    pub async fn apply(
        &self,
        stage: FilterStage,
        text: &str,
        ctx: &FilterContext,
        settings: &AppSettings,
        allow_leased: bool,
    ) -> FilterOutcome {
        let set = if allow_leased {
            FilterSet::All
        } else {
            FilterSet::Saved
        };
        self.apply_part(
            &mut FilterStageRun::new(stage),
            set,
            text,
            ctx,
            settings,
            std::future::pending(),
        )
        .await
    }

    /// Run only saved filters. For a split stage, use [Self::apply_part].
    pub async fn apply_saved(
        &self,
        stage: FilterStage,
        text: &str,
        ctx: &FilterContext,
        settings: &AppSettings,
    ) -> FilterOutcome {
        self.apply(stage, text, ctx, settings, false).await
    }

    /// Run only plugins and leases. For a split stage, use [Self::apply_part].
    pub async fn apply_leased(
        &self,
        stage: FilterStage,
        text: &str,
        ctx: &FilterContext,
        settings: &AppSettings,
    ) -> FilterOutcome {
        self.apply_part(
            &mut FilterStageRun::new(stage),
            FilterSet::Leased,
            text,
            ctx,
            settings,
            std::future::pending(),
        )
        .await
    }

    /// Reuse the same run across voice routing. Canceling the dictation drops
    /// any pending request and is distinct from a filter taking the words.
    pub async fn apply_part(
        &self,
        run: &mut FilterStageRun,
        set: FilterSet,
        text: &str,
        ctx: &FilterContext,
        settings: &AppSettings,
        canceled: impl Future<Output = ()>,
    ) -> FilterOutcome {
        if !FILTERABLE_MODES.contains(&ctx.mode.as_str()) || text.trim().is_empty() {
            return FilterOutcome::unchanged(text);
        }

        let stage = run.stage;
        let run_leased = set != FilterSet::Saved;
        let mut steps = Vec::new();
        if set != FilterSet::Leased {
            for f in load_text_filters(settings) {
                if f.enabled && f.stage == stage {
                    steps.push(FilterStep {
                        id: f.id,
                        name: f.name,
                        kind: f.kind,
                        url: f.url,
                        program: f.program,
                        args: f.args,
                        timeout_s: f64::from(f.timeout_ms) / 1000.0,
                        leased: false,
                        plugin: None,
                    });
                }
            }
        }
        if run_leased && let Some(engine) = &self.plugins {
            for plugin in engine.active(stage.as_str()) {
                steps.push(FilterStep {
                    id: format!("plugin:{}", plugin.id),
                    name: plugin.name.clone(),
                    kind: FilterKind::Program,
                    url: String::new(),
                    program: String::new(),
                    args: Vec::new(),
                    timeout_s: crate::plugins::FILTER_TIMEOUT.as_secs_f64(),
                    leased: true,
                    plugin: Some(plugin),
                });
            }
        }
        if run_leased && is_granted(settings, Permission::TextFilters) {
            for lease in self.leases.list_leases() {
                if lease.stage == stage && lease.modes.iter().any(|m| m == &ctx.mode) {
                    steps.push(FilterStep {
                        id: lease.id,
                        name: "API filter".to_owned(),
                        kind: FilterKind::Http,
                        url: lease.url,
                        program: String::new(),
                        args: Vec::new(),
                        timeout_s: f64::from(lease.timeout_ms) / 1000.0,
                        leased: true,
                        plugin: None,
                    });
                }
            }
        }

        if steps.is_empty() {
            return FilterOutcome::unchanged(text);
        }

        let started = Instant::now();
        let deadline = started + self.stage_budget.saturating_sub(run.spent);
        tokio::pin!(canceled);
        let mut current = text.to_owned();
        let mut users_text = text.to_owned();
        let mut taken = false;

        for (idx, step) in steps.iter().enumerate() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.as_secs_f64() < MIN_SLICE_SECS {
                if futures_util::poll!(&mut canceled).is_ready() {
                    return FilterOutcome::unchanged(text);
                }
                for skipped in &steps[idx..] {
                    self.emit_failure(
                        skipped,
                        stage,
                        format!(
                            "Skipped: this stage's {} s for filters ran out",
                            self.stage_budget.as_secs_f64()
                        ),
                    );
                }
                break;
            }

            let payload = json!({
                "v": FILTER_REQUEST_VERSION,
                "stage": stage.as_str(),
                "job_id": ctx.job_id,
                "mode": ctx.mode,
                "action_id": ctx.action_id,
                "text": current,
                "language": ctx.language,
                "app": ctx.app,
            });
            let step_timeout = Duration::from_secs_f64(step.timeout_s).min(remaining);

            let execute = async {
                if let (Some(plugin), Some(engine)) = (&step.plugin, &self.plugins) {
                    engine.filter(plugin, stage, payload, step_timeout).await
                } else {
                    let body = serde_json::to_vec(&payload).unwrap_or_default();
                    self.execute_step(step, body, step_timeout).await
                }
            };
            let verdict = tokio::select! {
                biased;
                () = &mut canceled => return FilterOutcome::unchanged(text),
                verdict = execute => verdict,
            };
            match verdict {
                FilterVerdict::Keep => {}
                FilterVerdict::Failed(reason) => {
                    self.emit_failure(step, stage, reason);
                }
                FilterVerdict::Replace(next_text) if !next_text.trim().is_empty() => {
                    if next_text != current {
                        current = next_text;
                        if !step.leased {
                            users_text = current.clone();
                        }
                    }
                }
                FilterVerdict::Cancel | FilterVerdict::Replace(_) => {
                    taken = true;
                    break;
                }
            }
        }

        run.spent += started.elapsed();
        FilterOutcome {
            changed: current != text,
            program_changed: current != users_text,
            text: current,
            canceled: taken,
        }
    }

    async fn execute_step(
        &self,
        step: &FilterStep,
        body: Vec<u8>,
        timeout: Duration,
    ) -> FilterVerdict {
        match step.kind {
            FilterKind::Http => {
                let mut headers = BTreeMap::new();
                headers.insert("Content-Type".to_owned(), CONTENT_TYPE_JSON.to_owned());
                let req = HttpRequest {
                    method: "POST".to_owned(),
                    url: step.url.clone(),
                    headers,
                    body,
                    timeout,
                    follow_redirects: false,
                    bypass_proxy: url_is_private(&step.url),
                    max_response_bytes: MAX_FILTER_REPLY_BYTES,
                };
                match self.transport.send(req).await {
                    Ok(resp) if resp.status == 204 => FilterVerdict::Keep,
                    Ok(resp) if (200..300).contains(&resp.status) => {
                        interpret_filter_reply(&resp.body)
                    }
                    Ok(resp) if (300..400).contains(&resp.status) => FilterVerdict::Failed(
                        format!("HTTP {}: redirects aren't followed", resp.status),
                    ),
                    Ok(resp) => FilterVerdict::Failed(format!("HTTP {}", resp.status)),
                    Err(err) => FilterVerdict::Failed(err.user_copy(timeout.as_secs_f64())),
                }
            }
            FilterKind::Program => {
                let mut stdin = body;
                stdin.push(b'\n');
                let spec = ProgramSpec {
                    program: step.program.clone(),
                    args: step.args.clone(),
                    stdin,
                    env: process_child_env(&BTreeMap::new()),
                    cwd: None,
                    timeout,
                };
                let out = self.launcher.run(spec).await;
                if let Some(err) = out.error {
                    return FilterVerdict::Failed(err);
                }
                if out.exit_code != Some(0) {
                    return FilterVerdict::Failed(format!(
                        "Exited with code {}",
                        out.exit_code.unwrap_or(-1)
                    ));
                }
                interpret_filter_reply(&out.stdout)
            }
        }
    }

    fn emit_failure(&self, step: &FilterStep, stage: FilterStage, reason: String) {
        let truncated: String = reason.chars().take(200).collect();
        self.bus.publish_app_event(AppEvent::FilterFailed {
            filter_id: step.id.clone(),
            name: step.name.clone(),
            stage: stage.as_str().to_owned(),
            reason: truncated,
        });
    }
}

/// Convenience helper for converting a single [`TextFilterConfig`] into a filter list.
#[must_use]
pub fn filter_settings_with(filters: &[TextFilterConfig]) -> AppSettings {
    let mut settings = AppSettings::default();
    settings.automation.automation_filters = filters
        .iter()
        .filter_map(|f| serde_json::to_value(f).ok())
        .collect();
    settings
}
