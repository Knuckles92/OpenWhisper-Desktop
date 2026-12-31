//! Application control port (`AppControlPort`) decoupling the Live API and MCP server
//! from the desktop controller, plus `FakeAppControl` for deterministic tests.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ow_core::{AppInfo, AppSettings, JobSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::catalog::{PublicAction, load_actions};

/// Snapshot of OpenWhisper's live recording / activity state (`LiveState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveState {
    pub recording: bool,
    pub busy: bool,
    pub meeting: bool,
    pub mode: Option<String>,
    pub action_id: Option<String>,
    pub job_id: Option<String>,
    pub version: String,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            recording: false,
            busy: false,
            meeting: false,
            mode: None,
            action_id: None,
            job_id: None,
            version: AppInfo::current().version,
        }
    }
}

/// Control error returned by [`AppControlPort`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppControlError {
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{message}")]
    PermissionDenied { permission: String, message: String },
}

impl AppControlError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Busy(_) => "busy",
            Self::NotFound(_) => "not_found",
            Self::Refused(_) => "refused",
            Self::Unavailable(_) => "unavailable",
            Self::PermissionDenied { .. } => "permission_denied",
        }
    }
}

/// Optional modes for a single recording. Neither changes the default profile.
#[derive(Debug, Clone, Copy)]
pub enum DictationTarget<'a> {
    Plain,
    Action(&'a str),
    Profile(&'a str),
    Route,
}

impl<'a> DictationTarget<'a> {
    pub fn parse(args: &'a serde_json::Map<String, Value>) -> Result<Self, AppControlError> {
        let id = |key| match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) if value.trim().is_empty() => Ok(None),
            Some(Value::String(value)) if value.chars().count() <= super::live::MAX_ID_CHARS => {
                Ok(Some(value.trim()))
            }
            _ => Err(AppControlError::Refused(format!(
                "{key} must be a string up to 64 characters."
            ))),
        };
        match (
            id("action_id")?,
            id("profile_id")?,
            args.get("route").unwrap_or(&Value::Bool(false)),
        ) {
            (Some(action), None, Value::Bool(false)) => Ok(Self::Action(action)),
            (None, Some(profile), Value::Bool(false)) => Ok(Self::Profile(profile)),
            (None, None, Value::Bool(true)) => Ok(Self::Route),
            (None, None, Value::Bool(false)) => Ok(Self::Plain),
            (_, _, Value::Bool(_)) => Err(AppControlError::Refused(
                "Choose at most one of action_id, profile_id, or route.".into(),
            )),
            _ => Err(AppControlError::Refused("route must be a boolean.".into())),
        }
    }
}

/// Cross-crate port implemented by `src-tauri` (or `ow-cli`) to serve live state,
/// recording controls, action triggers, notifications, and settings updates.
pub trait AppControlPort: Send + Sync {
    /// Current live recording/busy/meeting state.
    fn live_state(&self) -> Result<LiveState, AppControlError>;

    /// Public view of enabled actions.
    fn list_actions(&self) -> Result<Vec<PublicAction>, AppControlError>;

    /// Trigger an action on supplied `text`, returning the created `job_id`.
    fn run_action(
        &self,
        action_id: &str,
        text: &str,
        source: JobSource,
    ) -> Result<String, AppControlError>;

    /// Start recording a dictation (or for `action_id`), returning the created `job_id`.
    fn start_dictation(
        &self,
        action_id: Option<&str>,
        source: JobSource,
    ) -> Result<String, AppControlError>;

    fn start_targeted_dictation(
        &self,
        target: DictationTarget<'_>,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        match target {
            DictationTarget::Plain => self.start_dictation(None, source),
            DictationTarget::Action(id) => self.start_dictation(Some(id), source),
            DictationTarget::Profile(_) | DictationTarget::Route => Err(
                AppControlError::Unavailable("This recording mode needs the desktop app.".into()),
            ),
        }
    }

    /// Stop an active recording so it transcribes and delivers.
    fn stop_dictation(&self) -> Result<(), AppControlError>;

    /// Cancel an active recording or in-flight transcription.
    fn cancel(&self) -> Result<(), AppControlError>;

    /// Show a short notice near the user's pointer.
    fn notify(&self, text: &str, title: Option<&str>) -> Result<(), AppControlError>;

    /// Carry out one of [`crate::mcp::app_tools`]. Its permission and arguments have been checked.
    fn call_app_tool(
        &self,
        name: &str,
        _args: &serde_json::Map<String, Value>,
    ) -> Result<Value, AppControlError> {
        Err(AppControlError::Unavailable(format!(
            "{name} needs the RustyWhisper desktop app."
        )))
    }

    /// Read a snapshot of current `AppSettings`.
    fn get_settings(&self) -> AppSettings;

    /// Check grants and persist changes atomically. Return both snapshots for undo.
    fn update_settings(
        &self,
        changes: &BTreeMap<String, Value>,
    ) -> Result<(AppSettings, AppSettings), AppControlError>;
}

/// Recorded control calls captured by [`FakeAppControl`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedControlCall {
    RunAction {
        action_id: String,
        text: String,
        source: JobSource,
    },
    StartDictation {
        action_id: Option<String>,
        source: JobSource,
    },
    StopDictation,
    Cancel,
    Notify {
        text: String,
        title: Option<String>,
    },
}

struct FakeState {
    live_state: LiveState,
    settings: AppSettings,
    custom_actions: Option<Vec<PublicAction>>,
    fail_with: Option<AppControlError>,
    available: bool,
    run_job_id: String,
    start_job_id: String,
    calls: Vec<RecordedControlCall>,
}

/// Thread-safe in-memory [`AppControlPort`] implementation for unit and HTTP/MCP integration tests.
#[derive(Clone)]
pub struct FakeAppControl {
    inner: Arc<Mutex<FakeState>>,
}

impl Default for FakeAppControl {
    fn default() -> Self {
        Self::new(AppSettings::default())
    }
}

impl FakeAppControl {
    #[must_use]
    pub fn new(settings: AppSettings) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeState {
                live_state: LiveState::default(),
                settings,
                custom_actions: None,
                fail_with: None,
                available: true,
                run_job_id: "job-run".to_owned(),
                start_job_id: "job-rec".to_owned(),
                calls: Vec::new(),
            })),
        }
    }

    pub fn set_live_state(&self, state: LiveState) {
        self.inner.lock().expect("fake control lock").live_state = state;
    }

    pub fn set_settings(&self, settings: AppSettings) {
        self.inner.lock().expect("fake control lock").settings = settings;
    }

    pub fn mutate_settings(&self, f: impl FnOnce(&mut AppSettings)) {
        let mut guard = self.inner.lock().expect("fake control lock");
        f(&mut guard.settings);
    }

    pub fn set_actions(&self, actions: Vec<PublicAction>) {
        self.inner.lock().expect("fake control lock").custom_actions = Some(actions);
    }

    pub fn set_failure(&self, err: Option<AppControlError>) {
        self.inner.lock().expect("fake control lock").fail_with = err;
    }

    pub fn set_available(&self, available: bool) {
        self.inner.lock().expect("fake control lock").available = available;
    }

    #[must_use]
    pub fn recorded_calls(&self) -> Vec<RecordedControlCall> {
        self.inner.lock().expect("fake control lock").calls.clone()
    }

    pub fn clear_calls(&self) {
        self.inner.lock().expect("fake control lock").calls.clear();
    }
}

impl AppControlPort for FakeAppControl {
    fn live_state(&self) -> Result<LiveState, AppControlError> {
        let guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        Ok(guard.live_state.clone())
    }

    fn list_actions(&self) -> Result<Vec<PublicAction>, AppControlError> {
        let guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref custom) = guard.custom_actions {
            return Ok(custom.clone());
        }
        Ok(load_actions(&guard.settings)
            .into_iter()
            .filter(|a| a.enabled)
            .map(|a| a.public_view())
            .collect())
    }

    fn run_action(
        &self,
        action_id: &str,
        text: &str,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref err) = guard.fail_with {
            return Err(err.clone());
        }
        guard.calls.push(RecordedControlCall::RunAction {
            action_id: action_id.to_owned(),
            text: text.to_owned(),
            source,
        });
        Ok(guard.run_job_id.clone())
    }

    fn start_dictation(
        &self,
        action_id: Option<&str>,
        source: JobSource,
    ) -> Result<String, AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref err) = guard.fail_with {
            return Err(err.clone());
        }
        guard.live_state.recording = true;
        guard.live_state.action_id = action_id.map(str::to_owned);
        guard.live_state.job_id = Some(guard.start_job_id.clone());
        guard.calls.push(RecordedControlCall::StartDictation {
            action_id: action_id.map(str::to_owned),
            source,
        });
        Ok(guard.start_job_id.clone())
    }

    fn stop_dictation(&self) -> Result<(), AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref err) = guard.fail_with {
            return Err(err.clone());
        }
        guard.live_state.recording = false;
        guard.calls.push(RecordedControlCall::StopDictation);
        Ok(())
    }

    fn cancel(&self) -> Result<(), AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref err) = guard.fail_with {
            return Err(err.clone());
        }
        guard.live_state.recording = false;
        guard.live_state.busy = false;
        guard.calls.push(RecordedControlCall::Cancel);
        Ok(())
    }

    fn notify(&self, text: &str, title: Option<&str>) -> Result<(), AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        if !guard.available {
            return Err(AppControlError::Unavailable(
                "RustyWhisper is not ready right now.".to_owned(),
            ));
        }
        if let Some(ref err) = guard.fail_with {
            return Err(err.clone());
        }
        guard.calls.push(RecordedControlCall::Notify {
            text: text.to_owned(),
            title: title.map(str::to_owned),
        });
        Ok(())
    }

    fn get_settings(&self) -> AppSettings {
        self.inner
            .lock()
            .expect("fake control lock")
            .settings
            .clone()
    }

    fn update_settings(
        &self,
        changes: &BTreeMap<String, Value>,
    ) -> Result<(AppSettings, AppSettings), AppControlError> {
        let mut guard = self.inner.lock().expect("fake control lock");
        let next = ow_core::mcp_preferences::change(&guard.settings, changes)
            .map_err(AppControlError::Refused)?;
        let old = std::mem::replace(&mut guard.settings, next.clone());
        Ok((old, next))
    }
}
