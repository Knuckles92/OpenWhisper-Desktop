//! Event bus, Standard Webhooks signing & delivery, program hooks, and text filters.

pub mod event_bus;
pub mod filters;
pub mod meeting_events;
pub mod models;
pub mod programs;
pub mod signing;
pub mod webhooks;

pub use event_bus::{
    BusEvent, DEFAULT_BUFFER_SIZE, EVENT_SCHEMA_VERSION, EVENTS_GAP_TYPE, EventBus,
    EventSubscription, LABEL_CLAUDE_CHANNEL, LABEL_MCP_EVENTS, LABEL_PLUGINS, LABEL_PROGRAMS,
    LABEL_SSE, LABEL_WEBHOOKS, PUBLIC_EVENT_CATALOG, filter_public_event_types,
    is_known_event_type, is_public_event_type, new_event_id, now_iso_ms,
};
pub use filters::{
    FILTER_REQUEST_VERSION, FILTERABLE_MODES, FilterContext, FilterLease, FilterLeaseRegistry,
    FilterOutcome, FilterVerdict, LEASE_TTL_SECS, MAX_FILTER_REPLY_BYTES, MAX_LEASES,
    STAGE_BUDGET_SECS, TextFilterPipeline, interpret_filter_reply,
};
pub use meeting_events::{MAX_ANNOUNCED_MEETINGS, MeetingEventForwarder};
pub use models::{
    FILTER_TIMEOUT_DEFAULT_MS, FILTER_TIMEOUT_MAX_MS, FILTER_TIMEOUT_MIN_MS, FilterKind,
    FilterStage, MAX_FILTERS, MAX_PROGRAMS, MAX_WEBHOOKS, PROGRAM_TIMEOUT_DEFAULT_SECS,
    PROGRAM_TIMEOUT_MAX_SECS, ProgramHookConfig, TextFilterConfig, WebhookConfig,
    check_program_path_and_args, host_is_private, ip_is_private_or_local, is_absolute_program_path,
    is_loopback_host, is_loopback_ip, is_tailscale_peer_ip, is_tailscale_service_ip,
    load_program_hooks, load_text_filters, load_webhooks, new_hook_id, url_is_private,
    validate_program_hook, validate_text_filter, validate_url, validate_webhook,
    webhook_secret_name,
};
pub use programs::{
    FakeProgramLauncher, MAX_PROGRAM_RECORDS, MAX_STDOUT_BYTES, PROGRAM_TEST_EVENT_TYPE,
    ProgramHookEngine, ProgramLauncher, ProgramOutput, ProgramSpec, RunRecord,
    TokioProgramLauncher, is_sensitive_env_key, process_child_env, sanitize_child_env,
};
pub use signing::{
    DEFAULT_TOLERANCE_SECS, SECRET_PREFIX, constant_time_eq, decode_secret, new_secret,
    sign_payload, signed_headers, signed_headers_with_rotation, validate_secret_range,
    verify_signature,
};
pub use webhooks::{
    BoxFuture, CONTENT_TYPE_JSON, DeliveryRecord, HttpRequest, HttpResponse, HttpTransport,
    HttpTransportError, InMemorySecretStore, MAX_DELIVERY_RECORDS, MAX_REPLY_BYTES,
    MockHttpTransport, RETRY_AFTER_MAX_SECS, RETRY_DELAYS_SECS, ReqwestHttpTransport, SecretStore,
    WEBHOOK_TEST_EVENT_TYPE, WEBHOOK_TIMEOUT_SECS, WebhookDispatcher, ensure_webhook_secret,
    no_answer_copy, parse_retry_after, parse_retry_after_at, post_signed, post_signed_reply,
    rotate_webhook_secret, user_agent,
};

/// Ergonomic alias for [`ProgramHookEngine`].
pub type ProgramHookRunner = ProgramHookEngine;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ow_core::AppSettings;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::mcp::events::McpEventsManager;
use crate::plugins::{Plugin, PluginEngine};

/// Settings provider callback read dynamically by [`AutomationService`] on each event.
pub type SettingsProvider = Arc<dyn Fn() -> AppSettings + Send + Sync>;

/// Events one hook may fall behind before newer ones are dropped.
const HOOK_QUEUE: usize = 100;

/// Hand each event to every hook that wants it. Each hook has its own queue, so one that is down
/// and being retried does not hold up the others, and each gets its events in order.
async fn fan_out<H, F, Fut>(
    mut events: EventSubscription,
    mut stop: watch::Receiver<bool>,
    wanted: impl Fn(&BusEvent) -> Vec<(String, H)> + Send,
    run: F,
    missed: impl Fn(&H, &BusEvent) + Send,
) where
    H: Send + 'static,
    F: Fn(H, BusEvent) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut queues: HashMap<String, mpsc::Sender<(H, BusEvent)>> = HashMap::new();
    // Dropping the set on return ends deliveries that are still being retried.
    let mut workers = JoinSet::new();
    loop {
        let event = tokio::select! {
            _ = stop.changed() => return,
            next = events.recv() => match next {
                Ok(Some(event)) => event,
                Ok(None) => return,
                Err(_) => continue,
            },
        };
        for (id, hook) in wanted(&event) {
            let queue = queues.entry(id).or_insert_with(|| {
                let (sender, mut waiting) = mpsc::channel(HOOK_QUEUE);
                let run = run.clone();
                workers.spawn(async move {
                    while let Some((hook, event)) = waiting.recv().await {
                        run(hook, event).await;
                    }
                });
                sender
            });
            if let Err(full) = queue.try_send((hook, event.clone())) {
                tracing::warn!("A hook is too far behind; skipped {}", event.event_type);
                missed(&full.into_inner().0, &event);
            }
        }
    }
}

struct RunningService {
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

/// Opt-in [`EventBus`] subscriber coordinator dispatching automation events to configured
/// webhooks ([`WebhookDispatcher`]), program hooks ([`ProgramHookRunner`]), and MCP event
/// subscriptions ([`McpEventsManager`]).
///
/// Constructing one does nothing; the app calls [`Self::start`] once its window is up.
pub struct AutomationService {
    bus: EventBus,
    settings_provider: SettingsProvider,
    webhooks: Option<Arc<WebhookDispatcher>>,
    programs: Option<Arc<ProgramHookRunner>>,
    mcp_events: Option<Arc<McpEventsManager>>,
    plugins: Option<Arc<PluginEngine>>,
    running: Mutex<Option<RunningService>>,
}

impl AutomationService {
    /// Construct an idle [`AutomationService`] (not started; zero bus subscribers attached).
    #[must_use]
    pub fn new(
        bus: EventBus,
        settings_provider: SettingsProvider,
        webhooks: Option<Arc<WebhookDispatcher>>,
        programs: Option<Arc<ProgramHookRunner>>,
        mcp_events: Option<Arc<McpEventsManager>>,
    ) -> Self {
        Self {
            bus,
            settings_provider,
            webhooks,
            programs,
            mcp_events,
            plugins: None,
            running: Mutex::new(None),
        }
    }

    /// Send events to the user's plugins too.
    #[must_use]
    pub fn with_plugins(mut self, plugins: Arc<PluginEngine>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// Returns `true` if the opt-in subscriber loop is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
            .lock()
            .expect("automation service state lock")
            .is_some()
    }

    /// Explicitly subscribe to the [`EventBus`] and start dispatching events.
    ///
    /// Returns `true` if the service transitioned from stopped to running, or `false` if already
    /// running.
    pub fn start(&self) -> bool {
        let mut guard = self.running.lock().expect("automation service state lock");
        if guard.is_some() {
            return false;
        }

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = Vec::new();

        if let Some(dispatcher) = self.webhooks.clone() {
            let settings_fn = Arc::clone(&self.settings_provider);
            tasks.push(tokio::spawn(fan_out(
                self.bus.subscribe(None, LABEL_WEBHOOKS),
                shutdown_rx.clone(),
                move |event| {
                    load_webhooks(&settings_fn())
                        .into_iter()
                        .filter(|h| h.enabled && h.events.contains(&event.event_type))
                        .map(|h| (h.id.clone(), h))
                        .collect()
                },
                move |hook: WebhookConfig, event| {
                    let dispatcher = Arc::clone(&dispatcher);
                    async move {
                        dispatcher.deliver_event(&hook, &event).await;
                    }
                },
                |_, _| {},
            )));
        }

        if let Some(runner) = self.programs.clone() {
            let settings_fn = Arc::clone(&self.settings_provider);
            tasks.push(tokio::spawn(fan_out(
                self.bus.subscribe(None, LABEL_PROGRAMS),
                shutdown_rx.clone(),
                move |event| {
                    load_program_hooks(&settings_fn())
                        .into_iter()
                        .filter(|p| p.enabled && p.events.contains(&event.event_type))
                        .map(|p| (p.id.clone(), p))
                        .collect()
                },
                move |program: ProgramHookConfig, event| {
                    let runner = Arc::clone(&runner);
                    async move {
                        runner.run_event(&program, &event).await;
                    }
                },
                |_, _| {},
            )));
        }

        if let Some(engine) = self.plugins.clone() {
            let (wanted, late) = (Arc::clone(&engine), Arc::clone(&engine));
            tasks.push(tokio::spawn(fan_out(
                self.bus.subscribe(None, LABEL_PLUGINS),
                shutdown_rx.clone(),
                move |event| {
                    wanted
                        .active(&event.event_type)
                        .into_iter()
                        .map(|p| (p.id.clone(), p))
                        .collect()
                },
                move |plugin: Plugin, event| {
                    let engine = Arc::clone(&engine);
                    async move { engine.event(&plugin, &event).await }
                },
                move |plugin: &Plugin, event| late.skipped(plugin, event),
            )));
        }

        if let Some(mcp_events) = self.mcp_events.clone() {
            let mut sub = self.bus.subscribe(None, LABEL_MCP_EVENTS);
            let settings_fn = Arc::clone(&self.settings_provider);
            let mut stop_rx = shutdown_rx;
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        next = sub.recv() => {
                            match next {
                                Ok(Some(event)) => {
                                    let settings = settings_fn();
                                    let _ = mcp_events.deliver_event(&event, &settings).await;
                                }
                                Ok(None) => break,
                                Err(_) => continue,
                            }
                        }
                    }
                }
            }));
        }

        *guard = Some(RunningService { shutdown_tx, tasks });
        true
    }

    /// Explicitly stop all subscriber tasks and drop their [`EventBus`] subscriptions.
    ///
    /// Safe and idempotent to call even when already stopped.
    pub async fn stop(&self) {
        let running = self
            .running
            .lock()
            .expect("automation service state lock")
            .take();
        if let Some(state) = running {
            let _ = state.shutdown_tx.send(true);
            for handle in state.tasks {
                let _ = handle.await;
            }
        }
    }
}

impl Drop for AutomationService {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.running.lock()
            && let Some(state) = guard.take()
        {
            let _ = state.shutdown_tx.send(true);
            for handle in state.tasks {
                handle.abort();
            }
        }
    }
}
