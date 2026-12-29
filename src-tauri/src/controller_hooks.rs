//! Saved webhooks, programs and text filters (Settings > Hooks): storage, startup and running
//! filters on dictation.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use ow_automation::error::AutomationError;
use ow_automation::hooks::event_bus::{EventBus, PUBLIC_EVENT_CATALOG};
use ow_automation::hooks::filters::{FilterContext, FilterLeaseRegistry, TextFilterPipeline};
use ow_automation::hooks::models::{
    FilterStage, ProgramHookConfig, TextFilterConfig, WebhookConfig, load_program_hooks,
    load_text_filters, load_webhooks, new_hook_id, validate_program_hook, validate_text_filter,
    validate_webhook, webhook_secret_name,
};
use ow_automation::hooks::programs::ProgramLauncher;
use ow_automation::hooks::webhooks::{
    HttpTransport, SecretStore, WebhookDispatcher, ensure_webhook_secret, rotate_webhook_secret,
};
use ow_automation::hooks::{AutomationService, ProgramHookRunner};
use ow_automation::mcp::events::{McpEventsManager, SystemHostResolver};
use ow_automation::plugins::PluginEngine;
use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::controller::{AppController, ControllerError, ControllerResult, run_future_sync};
use crate::hotkeys_runtime::spawn_async;

/// Shown when a filter took the words instead of having them pasted.
pub(crate) const FILTER_HANDLED_MESSAGE: &str = "Not pasted — a text filter handled it";
const MAX_RECENT: usize = 5;

/// A hook to save. New ones have an empty `id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "item", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HookItem {
    Webhook(WebhookConfig),
    Program(ProgramHookConfig),
    Filter(TextFilterConfig),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HookKind {
    Webhook,
    Program,
    Filter,
}

/// One delivery or run, newest first in [`HooksState::recent`].
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HookResult {
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_type: Option<String>,
    pub ok: bool,
    pub message: String,
}

/// Mirrors `HooksState` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HooksState {
    pub webhooks: Vec<WebhookConfig>,
    pub programs: Vec<ProgramHookConfig>,
    pub filters: Vec<TextFilterConfig>,
    pub leases: Vec<ow_automation::hooks::FilterLease>,
    /// `(type, what happened)`.
    pub event_types: Vec<(String, String)>,
    pub recent: BTreeMap<String, Vec<HookResult>>,
}

/// Everything that runs saved hooks.
pub struct HookEngines {
    webhooks: Arc<WebhookDispatcher>,
    programs: Arc<ProgramHookRunner>,
    filters: TextFilterPipeline,
    pub(crate) leases: FilterLeaseRegistry,
    pub(crate) mcp_events: Arc<McpEventsManager>,
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) plugins: Arc<PluginEngine>,
    pub(crate) transport: Arc<dyn HttpTransport>,
    service: AutomationService,
}

impl HookEngines {
    pub(crate) fn new(
        transport: Arc<dyn HttpTransport>,
        launcher: Arc<dyn ProgramLauncher>,
        secrets: Arc<dyn SecretStore>,
        bus: EventBus,
        settings: Arc<RwLock<AppSettings>>,
        profile: &std::path::Path,
        listening: impl Fn() -> bool + Clone + Send + Sync + 'static,
    ) -> Self {
        let webhooks = Arc::new(WebhookDispatcher::new(
            Arc::clone(&transport),
            Arc::clone(&secrets),
        ));
        let programs = Arc::new(ProgramHookRunner::new(Arc::clone(&launcher)));
        let leases = FilterLeaseRegistry::default();
        let live = move || {
            let mut snapshot = settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            snapshot.automation.mcp_enabled = listening();
            snapshot
        };
        let delivery = live.clone();
        let mcp_events = Arc::new(
            McpEventsManager::new(
                Arc::clone(&transport),
                Arc::clone(&secrets),
                Arc::new(SystemHostResolver),
            )
            .with_profile(profile.join("mcp_event_subscriptions.json"))
            .with_delivery_gate(Arc::new(move |origin| {
                let auth = delivery().automation;
                auth.mcp_enabled
                    && auth.api_live_events
                    && auth.mcp_events_enabled
                    && (origin == ow_automation::mcp::events::ORIGIN_LOCAL
                        || auth.mcp_tailscale_enabled)
            })),
        );
        let plugins = Arc::new(PluginEngine::new(
            Arc::clone(&launcher),
            Arc::new(live.clone()),
            Arc::new(crate::adapters::pythons_on_path),
        ));
        let service = AutomationService::new(
            bus.clone(),
            Arc::new(live),
            Some(Arc::clone(&webhooks)),
            Some(Arc::clone(&programs)),
            Some(Arc::clone(&mcp_events)),
        )
        .with_plugins(Arc::clone(&plugins));
        Self {
            filters: TextFilterPipeline::new(Arc::clone(&transport), launcher, leases.clone(), bus)
                .with_plugins(Arc::clone(&plugins)),
            plugins,
            transport,
            webhooks,
            programs,
            leases,
            mcp_events,
            secrets,
            service,
        }
    }
}

/// What came out of a filter stage.
pub(crate) enum Filtered {
    /// The words to go on with, and whether a program other than the user's own changed them.
    Words { text: String, by_program: bool },
    /// A filter took the words; nothing is pasted.
    Handled,
}

/// Which filters may run.
#[derive(Clone, Copy)]
pub(crate) enum FilterSet {
    Saved,
    /// Filters a program leased over the live API.
    Leased,
    All,
}

fn invalid(err: AutomationError) -> ControllerError {
    ControllerError::InvalidInput(err.to_string())
}

fn rows<T: Serialize>(items: &[T]) -> Vec<Value> {
    items.iter().map(|item| json!(item)).collect()
}

/// Replace the item with the same ID, or add it.
fn put<T: Clone>(items: &mut Vec<T>, item: &T, same: impl Fn(&T) -> bool) {
    match items.iter_mut().find(|i| same(i)) {
        Some(old) => *old = item.clone(),
        None => items.push(item.clone()),
    }
}

impl AppController {
    pub(crate) fn hook_engines(&self) -> Arc<HookEngines> {
        Arc::clone(
            &self
                .hooks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Replace the network and programs hooks use. For tests.
    pub fn set_hook_ports(
        &self,
        transport: Arc<dyn HttpTransport>,
        launcher: Arc<dyn ProgramLauncher>,
    ) {
        let secrets = Arc::clone(&self.hook_engines().secrets);
        let engines = HookEngines::new(
            transport,
            launcher,
            secrets,
            self.event_bus().clone(),
            Arc::clone(&self.settings),
            &self.paths().data_dir,
            self.servers().mcp_running_probe(),
        );
        *self
            .hooks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(engines);
    }

    /// Start sending app events to the saved hooks the user turned on.
    pub fn start_hooks(&self) {
        if let Err(err) = self.adopt_old_webhooks() {
            warn!("Could not bring over earlier webhooks: {err}");
        }
        let engines = self.hook_engines();
        spawn_async(async move {
            engines.service.start();
        });
    }

    /// Earlier builds kept webhooks in their own file and only ever sent tests to them, so they
    /// come over switched off for the user to review.
    fn adopt_old_webhooks(&self) -> ControllerResult<()> {
        let old = self.paths.data_dir.join("automation_webhooks.json");
        let Ok(raw) = std::fs::read_to_string(&old) else {
            return Ok(());
        };
        let items: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        for item in items {
            let word = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
            let events: Vec<String> = item["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|event| match event {
                    "dictation.completed" => "transcription.completed".to_owned(),
                    "walkthrough.completed" => "walkthrough.finished".to_owned(),
                    other => other.to_owned(),
                })
                .collect();
            let hook = WebhookConfig {
                id: String::new(),
                name: word("name"),
                url: word("url"),
                events,
                enabled: false,
            };
            if let Err(err) = self.save_hook(HookItem::Webhook(hook)) {
                warn!("An earlier webhook was not brought over: {err}");
            }
        }
        std::fs::rename(&old, old.with_extension("json.old"))?;
        Ok(())
    }

    #[must_use]
    pub fn hooks_state(&self) -> HooksState {
        let settings = self.core_settings_snapshot();
        let engines = self.hook_engines();
        let webhooks = load_webhooks(&settings);
        let programs = load_program_hooks(&settings);
        let mut recent = BTreeMap::new();
        for hook in &webhooks {
            let rows = engines.webhooks.deliveries(&hook.id);
            recent.insert(
                hook.id.clone(),
                rows.into_iter()
                    .take(MAX_RECENT)
                    .map(|r| HookResult {
                        at: r.at,
                        event_type: Some(r.event_type),
                        ok: r.ok,
                        message: match (r.error.is_empty(), r.status) {
                            (true, Some(status)) => format!("{status} · {} ms", r.elapsed_ms),
                            _ => r.error,
                        },
                    })
                    .collect(),
            );
        }
        for program in &programs {
            let rows = engines.programs.runs(&program.id);
            recent.insert(
                program.id.clone(),
                rows.into_iter()
                    .take(MAX_RECENT)
                    .map(|r| HookResult {
                        at: r.at,
                        event_type: None,
                        ok: r.ok,
                        message: match (r.error.is_empty(), r.exit_code) {
                            (true, Some(code)) => format!("Exit {code} · {} ms", r.elapsed_ms),
                            _ => r.error,
                        },
                    })
                    .collect(),
            );
        }
        HooksState {
            webhooks,
            programs,
            filters: load_text_filters(&settings),
            leases: engines.leases.list_leases(),
            event_types: PUBLIC_EVENT_CATALOG
                .iter()
                .map(|(name, about)| ((*name).to_owned(), (*about).to_owned()))
                .collect(),
            recent,
        }
    }

    /// Check and save one hook. Changes apply to the next event or dictation.
    pub fn save_hook(&self, item: HookItem) -> ControllerResult<HooksState> {
        let new_id = |id: &mut String| {
            if id.trim().is_empty() {
                *id = new_hook_id();
            }
        };
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            match item {
                HookItem::Webhook(mut hook) => {
                    new_id(&mut hook.id);
                    let mut saved = load_webhooks(current);
                    validate_webhook(&hook, &saved).map_err(invalid)?;
                    put(&mut saved, &hook, |h| h.id == hook.id);
                    next.automation.automation_webhooks = rows(&saved);
                }
                HookItem::Program(mut program) => {
                    new_id(&mut program.id);
                    let mut saved = load_program_hooks(current);
                    validate_program_hook(&program, &saved).map_err(invalid)?;
                    put(&mut saved, &program, |p| p.id == program.id);
                    next.automation.automation_programs = rows(&saved);
                }
                HookItem::Filter(mut filter) => {
                    new_id(&mut filter.id);
                    let mut saved = load_text_filters(current);
                    validate_text_filter(&filter, &saved).map_err(invalid)?;
                    put(&mut saved, &filter, |f| f.id == filter.id);
                    next.automation.automation_filters = rows(&saved);
                }
            }
            Ok(next)
        })?;
        Ok(self.hooks_state())
    }

    pub fn delete_hook(&self, kind: HookKind, id: &str) -> ControllerResult<HooksState> {
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            let automation = &mut next.automation;
            let list = match kind {
                HookKind::Webhook => &mut automation.automation_webhooks,
                HookKind::Program => &mut automation.automation_programs,
                HookKind::Filter => &mut automation.automation_filters,
            };
            list.retain(|row| row["id"].as_str() != Some(id));
            Ok(next)
        })?;
        if kind == HookKind::Webhook
            && let Err(err) = self
                .hook_engines()
                .secrets
                .delete_secret(&webhook_secret_name(id))
        {
            warn!("Could not remove the webhook's signing secret: {err}");
        }
        Ok(self.hooks_state())
    }

    /// Send a test event to a webhook, or run a program with one.
    pub async fn test_hook(&self, kind: HookKind, id: &str) -> ControllerResult<HooksState> {
        let settings = self.core_settings_snapshot();
        let engines = self.hook_engines();
        let gone = || ControllerError::NotFound("That hook was not found.".to_owned());
        match kind {
            HookKind::Webhook => {
                let hook = load_webhooks(&settings).into_iter().find(|h| h.id == id);
                engines.webhooks.send_test(&hook.ok_or_else(gone)?).await;
            }
            HookKind::Program => {
                let found = load_program_hooks(&settings)
                    .into_iter()
                    .find(|p| p.id == id);
                engines.programs.run_test(&found.ok_or_else(gone)?).await;
            }
            HookKind::Filter => {
                return Err(ControllerError::InvalidInput(
                    "Text filters run when you dictate.".to_owned(),
                ));
            }
        }
        Ok(self.hooks_state())
    }

    /// The secret receivers check signatures with, for the user to copy.
    pub fn webhook_secret(&self, id: &str, make_new: bool) -> ControllerResult<String> {
        if !load_webhooks(&self.core_settings_snapshot())
            .iter()
            .any(|h| h.id == id)
        {
            return Err(ControllerError::NotFound(
                "That webhook was not found.".to_owned(),
            ));
        }
        let engines = self.hook_engines();
        if make_new {
            rotate_webhook_secret(engines.secrets.as_ref(), id)
        } else {
            ensure_webhook_secret(engines.secrets.as_ref(), id)
        }
        .map_err(invalid)
    }

    /// The number and reference (`W-001`) of a walkthrough, for events.
    pub(crate) fn walkthrough_number(&self, id: &str) -> (Option<u64>, String) {
        let reference = ow_db::refs::RefRepository::new(self.database().clone())
            .get(ow_db::refs::RecordKind::Walkthrough, id)
            .ok()
            .flatten()
            .unwrap_or_default();
        let number = reference.rsplit('-').next().and_then(|n| n.parse().ok());
        (number, reference)
    }

    /// Run one stage of text filters. A filter that fails leaves the words as they were.
    pub(crate) fn filter_words(
        &self,
        stage: FilterStage,
        text: &str,
        context: FilterContext,
        set: FilterSet,
    ) -> Filtered {
        let keep = Filtered::Words {
            text: text.to_owned(),
            by_program: false,
        };
        if text.trim().is_empty() {
            return keep;
        }
        let (engines, settings) = (self.hook_engines(), self.core_settings_snapshot());
        let words = text.to_owned();
        let outcome = run_future_sync(async move {
            let filters = &engines.filters;
            match set {
                FilterSet::Saved => {
                    filters
                        .apply_saved(stage, &words, &context, &settings)
                        .await
                }
                FilterSet::Leased => {
                    filters
                        .apply_leased(stage, &words, &context, &settings)
                        .await
                }
                FilterSet::All => {
                    filters
                        .apply(stage, &words, &context, &settings, true)
                        .await
                }
            }
        });
        match outcome {
            None => keep,
            Some(done) if done.canceled || done.text.trim().is_empty() => Filtered::Handled,
            Some(done) => Filtered::Words {
                text: done.text,
                by_program: done.program_changed,
            },
        }
    }
}
