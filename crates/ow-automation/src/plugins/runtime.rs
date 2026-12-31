//! Running plugins the user turned on.
//!
//! Every call starts a fresh Python process that ends with it, so a plugin that crashes or hangs
//! costs only its own answer. This is not a sandbox: the code has the user's own permissions,
//! which is why each copy needs their approval.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_core::AppSettings;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tracing::{debug, error, info};

use super::library::{Plugin, installed};
use crate::error::{AutomationError, AutomationResult};
use crate::hooks::event_bus::BusEvent;
use crate::hooks::filters::{FilterVerdict, interpret_filter_reply};
use crate::hooks::models::FilterStage;
use crate::hooks::programs::{
    MAX_STDOUT_BYTES, ProgramLauncher, ProgramOutput, ProgramSpec, process_child_env,
};

const WORKER: &str = include_str!("worker.py");
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest a plugin may hold up dictated words.
pub(crate) const FILTER_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RUNS: usize = 200;
const SHOWN_RUNS: usize = 20;
const CANCELED: &str = "Canceled";
/// All a plugin gets from the environment. API keys in the user's shell stay out of it.
const KEPT_ENV: &[&str] = &[
    "HOME",
    "PATH",
    "LANG",
    "LC_ALL",
    "TMP",
    "TMPDIR",
    "TEMP",
    "SYSTEMROOT",
    // Windows resolves common cache paths through %SystemDrive%. Without it
    // those paths can become literal subfolders in the working directory.
    #[cfg(windows)]
    "SYSTEMDRIVE",
    "WINDIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
];

/// One call of a plugin, for the list in its details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PluginRun {
    pub at: String,
    pub trigger: String,
    pub elapsed_ms: u64,
    pub result: String,
    pub ok: bool,
}

/// Programs that may be Python on this computer, best first.
pub type PythonFinder = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
type SettingsReader = Arc<dyn Fn() -> AppSettings + Send + Sync>;

/// Whether the user paused every plugin for this launch.
#[must_use]
pub fn plugins_paused() -> bool {
    std::env::var("OPENWHISPER_DISABLE_PLUGINS").is_ok_and(|v| v == "1")
}

pub struct PluginEngine {
    launcher: Arc<dyn ProgramLauncher>,
    settings: SettingsReader,
    find_python: PythonFinder,
    python: tokio::sync::Mutex<Option<String>>,
    /// Calls by plugin digest, newest first.
    runs: Mutex<VecDeque<(String, PluginRun)>>,
    /// Ticks when plugins are changed, so a call in progress can see it was turned off.
    changed: watch::Sender<u64>,
}

impl PluginEngine {
    #[must_use]
    pub fn new(
        launcher: Arc<dyn ProgramLauncher>,
        settings: SettingsReader,
        find_python: PythonFinder,
    ) -> Self {
        Self {
            launcher,
            settings,
            find_python,
            python: tokio::sync::Mutex::new(None),
            runs: Mutex::default(),
            changed: watch::channel(0).0,
        }
    }

    /// Plugins that are on and run at `trigger`, in order.
    #[must_use]
    pub fn active(&self, trigger: &str) -> Vec<Plugin> {
        if plugins_paused() {
            return Vec::new();
        }
        installed(&(self.settings)())
            .into_iter()
            .filter(|p| p.enabled && p.triggers.iter().any(|t| t == trigger))
            .collect()
    }

    /// Tell calls in progress that plugins were turned on or off, changed or removed.
    pub fn plugins_changed(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    #[must_use]
    pub fn recent(&self, plugin: &Plugin) -> Vec<PluginRun> {
        self.lock_runs()
            .iter()
            .filter(|(digest, _)| *digest == plugin.digest)
            .take(SHOWN_RUNS)
            .map(|(_, run)| run.clone())
            .collect()
    }

    fn lock_runs(&self) -> std::sync::MutexGuard<'_, VecDeque<(String, PluginRun)>> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_on(&self, plugin: &Plugin) -> bool {
        !plugins_paused()
            && installed(&(self.settings)())
                .iter()
                .any(|p| p.enabled && p.digest == plugin.digest && p.options == plugin.options)
    }

    async fn turned_off(&self, plugin: &Plugin) {
        let mut changes = self.changed.subscribe();
        while self.is_on(plugin) {
            if changes.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// Check a plugin's syntax and its `handle` function. Its code is not run.
    pub async fn check(&self, plugin: &Plugin) -> AutomationResult<()> {
        self.call(plugin, None, EVENT_TIMEOUT)
            .await
            .map(|_| ())
            .map_err(AutomationError::validation)
    }

    /// Give dictated words to a plugin.
    pub(crate) async fn filter(
        &self,
        plugin: &Plugin,
        stage: FilterStage,
        request: Value,
        timeout: Duration,
    ) -> FilterVerdict {
        let started = Instant::now();
        // Finding Python can itself run several probes, each with its own
        // timeout. The stage's limit includes this work and the worker call.
        let timeout = timeout.min(FILTER_TIMEOUT);
        let call = self.call(plugin, Some(request), timeout);
        let reply = tokio::select! {
            reply = tokio::time::timeout(timeout, call) => reply.unwrap_or_else(|_| {
                Err(format!("Timed out after {} s", timeout.as_secs_f64()))
            }),
            () = self.turned_off(plugin) => {
                self.record(plugin, stage.as_str(), started, CANCELED, true);
                return FilterVerdict::Keep;
            }
        };
        let verdict = reply.map_or_else(FilterVerdict::Failed, |r| interpret_filter_reply(&r));
        let (result, ok) = match &verdict {
            FilterVerdict::Failed(reason) => (reason.as_str(), false),
            FilterVerdict::Keep => ("Kept the words", true),
            FilterVerdict::Replace(_) => ("Changed the words", true),
            FilterVerdict::Cancel => ("Stopped delivery", true),
        };
        self.record(plugin, stage.as_str(), started, result, ok);
        verdict
    }

    /// Tell a plugin about an event. A plugin turned off since then hears nothing.
    pub async fn event(&self, plugin: &Plugin, event: &BusEvent) {
        if !self.is_on(plugin) {
            return;
        }
        let started = Instant::now();
        let request = serde_json::to_value(event).unwrap_or(Value::Null);
        let (result, ok) = tokio::select! {
            reply = self.call(plugin, Some(request), EVENT_TIMEOUT) => match reply {
                Ok(_) => ("Completed".to_owned(), true),
                Err(reason) => (reason, false),
            },
            () = self.turned_off(plugin) => (CANCELED.to_owned(), true),
        };
        self.record(plugin, &event.event_type, started, &result, ok);
    }

    /// Note that a plugin fell too far behind to hear about an event.
    pub(crate) fn skipped(&self, plugin: &Plugin, event: &BusEvent) {
        let reason = "Too far behind, skipped";
        self.record(plugin, &event.event_type, Instant::now(), reason, false);
    }

    fn record(&self, plugin: &Plugin, trigger: &str, started: Instant, result: &str, ok: bool) {
        let run = PluginRun {
            at: Utc::now().to_rfc3339(),
            trigger: trigger.to_owned(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            result: result.to_owned(),
            ok,
        };
        // Results are OpenWhisper's own words, never the plugin's, which may quote the user.
        let (label, ms) = (plugin.label(), run.elapsed_ms);
        if !ok {
            error!("Plugin {label}, {trigger}: {result} ({ms} ms)");
        } else if trigger == "transcription.preview" {
            debug!("Plugin {label}, {trigger}: {result} ({ms} ms)");
        } else {
            info!("Plugin {label}, {trigger}: {result} ({ms} ms)");
        }
        let mut runs = self.lock_runs();
        runs.push_front((plugin.digest.clone(), run));
        runs.truncate(MAX_RUNS);
    }

    /// Run the worker once. Without a request it only checks the code. An error is ready to show.
    async fn call(
        &self,
        plugin: &Plugin,
        request: Option<Value>,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let checking = request.is_none();
        let python = self.python().await?;
        let packet = json!({
            "source": plugin.source,
            "options": plugin.options,
            "request": request,
        });
        let args = ["-I", "-S", "-c", WORKER];
        let done = self
            .run(&python, &args, packet.to_string().into_bytes(), timeout)
            .await;
        if let Some(reason) = done.error {
            return Err(reason);
        }
        match done.exit_code {
            Some(0) if done.stdout.is_empty() || done.stdout.len() >= MAX_STDOUT_BYTES => {
                Err("Missing or oversized plugin reply".to_owned())
            }
            Some(0) => Ok(done.stdout),
            Some(3) if checking => {
                Err("Define handle(request, options) with two positional arguments.".to_owned())
            }
            // The worker says only which line failed.
            Some(2) => {
                let lines = plugin.source.lines().count();
                let line = std::str::from_utf8(&done.stdout)
                    .ok()
                    .and_then(|text| text.parse::<usize>().ok())
                    .filter(|line| (1..=lines).contains(line));
                Err(line.map_or_else(
                    || "Plugin error".to_owned(),
                    |line| format!("Plugin error on line {line}"),
                ))
            }
            Some(code) => Err(format!("Worker exited with code {code}")),
            None => Err("Couldn't run the plugin worker".to_owned()),
        }
    }

    async fn run(
        &self,
        python: &str,
        args: &[&str],
        stdin: Vec<u8>,
        timeout: Duration,
    ) -> ProgramOutput {
        let mut env = process_child_env(&BTreeMap::new());
        env.retain(|key, _| KEPT_ENV.iter().any(|kept| key.eq_ignore_ascii_case(kept)));
        self.launcher
            .run(ProgramSpec {
                program: python.to_owned(),
                args: args.iter().map(ToString::to_string).collect(),
                stdin,
                env,
                cwd: None,
                timeout,
            })
            .await
    }

    /// The Python to run plugins with. Looked for once, then kept.
    pub async fn python(&self) -> Result<String, String> {
        let mut known = self.python.lock().await;
        if let Some(python) = &*known {
            return Ok(python.clone());
        }
        for candidate in (self.find_python)() {
            // Windows has a "python" that only opens the Store, so ask before trusting a name.
            let ask = "import sys; sys.exit(0 if sys.version_info >= (3, 9) else 4)";
            let done = self
                .run(
                    &candidate,
                    &["-I", "-S", "-c", ask],
                    Vec::new(),
                    Duration::from_secs(5),
                )
                .await;
            if done.error.is_none() && done.exit_code == Some(0) {
                *known = Some(candidate.clone());
                return Ok(candidate);
            }
        }
        Err("Plugins need Python 3.9 or later. Install it from python.org.".to_owned())
    }
}
