//! Real production adapters bridging `ow-platform`, `ow-audio`, `ow-ai`, `ow-automation`,
//! and `ow-meeting` traits with zero `unsafe` code.

pub(crate) mod action_programs;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ow_ai::agents::{AgentDiscovery, CliAgentRunner, OsProcessProbe, quick_answer};
use ow_ai::command::{CaretContextPort, ClipboardSelectionPort};
use ow_ai::error::CancelToken as AiCancelToken;
use ow_ai::judge::FastJudge;
use ow_ai::text::app_styles::{FocusIdentity, FocusSnapshot as AiFocusSnapshot};
use ow_audio::meeting::{CaptureStartError, MeetingCapture, SystemAudioPolicy};
use ow_audio::{AudioBackend, DeviceKind, TARGET_SAMPLE_RATE_HZ};
use ow_automation::actions::catalog::{Action, ActionOutput};
use ow_automation::actions::routing::{JudgeAnswers, RoutePlan, RoutingFailure, VoiceRouteJudge};
use ow_automation::actions::runtime::{ActionOutcome, AgentDispatcher, ClipboardSink, LinkOpener};
use ow_automation::error::{AutomationError, AutomationResult};
use ow_automation::hooks::webhooks::{BoxFuture, SecretStore};
use ow_core::AppIdentity;
use ow_meeting::capture::{
    AudioChannel, AudioFrame, CaptureHealth, MeetingAudioPort, mix_loopback_to_mono,
};
use ow_meeting::error::{MeetingError, MeetingResult};
use ow_platform::autopaste::SyntheticKeysPort;
use ow_platform::clipboard::ClipboardPort;
use ow_platform::credentials::CredentialStore;
use ow_platform::focus::FocusContextPort;
use tokio::sync::broadcast;

// ---------------------------------------------------------------------------
// 0. ow_ai::judge::FastJudge -> ow_automation::actions::routing::VoiceRouteJudge
// ---------------------------------------------------------------------------

/// Asks the configured Fast judgments model which action the dictated words are for.
pub struct FastVoiceRouteJudge {
    judge: Arc<dyn FastJudge>,
    label: String,
}

impl FastVoiceRouteJudge {
    #[must_use]
    pub fn new(judge: Arc<dyn FastJudge>, label: String) -> Self {
        Self { judge, label }
    }
}

impl VoiceRouteJudge for FastVoiceRouteJudge {
    fn destination_label(&self) -> String {
        self.label.clone()
    }

    fn judge<'a>(
        &'a self,
        plan: &'a RoutePlan,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<JudgeAnswers, RoutingFailure>> {
        Box::pin(async move {
            let answers = self
                .judge
                .judge(
                    &plan.state,
                    &plan.questions,
                    Some(timeout.as_secs_f64()),
                    &AiCancelToken::new(),
                )
                .await
                .ok_or(RoutingFailure::Unreachable)?;
            serde_json::from_value(answers).map_err(|_| RoutingFailure::Unreachable)
        })
    }
}

// ---------------------------------------------------------------------------
// 1. OS CredentialStore -> ow_automation::hooks::webhooks::SecretStore
// ---------------------------------------------------------------------------

/// Production [`SecretStore`] backed by [`CredentialStore`] (Windows Credential Manager / OS keyring).
pub struct KeyringSecretStore {
    store: Arc<dyn CredentialStore>,
    service: String,
}

impl KeyringSecretStore {
    #[must_use]
    pub fn new(store: Arc<dyn CredentialStore>) -> Self {
        Self {
            store,
            service: AppIdentity::openwhisper().credential_service.to_owned(),
        }
    }
}

impl SecretStore for KeyringSecretStore {
    fn get_secret(&self, key: &str) -> AutomationResult<Option<String>> {
        self.store
            .get(&self.service, key)
            .map_err(|err| AutomationError::Internal(format!("credential read failed: {err}")))
    }

    fn set_secret(&self, key: &str, value: &str) -> AutomationResult<()> {
        self.store
            .set(&self.service, key, value)
            .map_err(|err| AutomationError::Internal(format!("credential write failed: {err}")))
    }

    fn delete_secret(&self, key: &str) -> AutomationResult<()> {
        let _ = self
            .store
            .remove(&self.service, key)
            .map_err(|err| AutomationError::Internal(format!("credential delete failed: {err}")))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 2. Platform Clipboard -> ow_automation::actions::runtime::ClipboardSink
// ---------------------------------------------------------------------------

/// Production [`ClipboardSink`] delegating to [`ClipboardPort`].
pub struct PlatformClipboardSink {
    clipboard: Arc<dyn ClipboardPort>,
}

impl PlatformClipboardSink {
    #[must_use]
    pub fn new(clipboard: Arc<dyn ClipboardPort>) -> Self {
        Self { clipboard }
    }
}

impl ClipboardSink for PlatformClipboardSink {
    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.clipboard
            .write_text(text)
            .map_err(|err| err.to_string())
    }

    fn copy_rich(&self, text: &str, html: Option<&str>) -> Result<(), String> {
        self.clipboard
            .write_rich_text(text, html, None)
            .map_err(|err| err.to_string())
    }
}

// ---------------------------------------------------------------------------
// 3. Validated HTTP/HTTPS OS URL Launcher -> LinkOpener
// ---------------------------------------------------------------------------

/// Production [`LinkOpener`] validating strictly `http://` or `https://` URLs before launching.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsLinkOpener;

impl OsLinkOpener {
    /// Validate that `uri` is strictly `http://` or `https://` without control characters or whitespace.
    pub fn validate_http_url(uri: &str) -> Result<String, String> {
        let trimmed = uri.trim();
        if trimmed.is_empty() {
            return Err("URL must not be empty.".to_owned());
        }
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return Err("Only http:// and https:// URLs can be opened.".to_owned());
        }
        if trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '<' | '>' | '`'))
        {
            return Err("URL contains invalid or unsafe characters.".to_owned());
        }
        Ok(trimmed.to_owned())
    }
}

impl LinkOpener for OsLinkOpener {
    fn open_url(&self, uri: &str) -> Result<(), String> {
        ow_platform::launch::open_action_link(uri)
    }
}

// ---------------------------------------------------------------------------
// 4. ow_ai::agents::CliAgentRunner -> AgentDispatcher
// ---------------------------------------------------------------------------

/// Production [`AgentDispatcher`] wired to [`CliAgentRunner`].
pub struct CliAgentDispatcher {
    runner: Arc<CliAgentRunner>,
}

/// Discover both PATH executables and installer locations omitted from GUI sessions.
#[must_use]
pub fn default_agent_discovery() -> AgentDiscovery {
    let mut candidates: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for spec in ow_ai::agents::AGENT_SPECS {
        let found = ow_platform::launch::installed_agent_candidates(spec.id);
        candidates.insert(spec.id.to_owned(), found);
    }
    AgentDiscovery::with_candidates(Arc::new(OsProcessProbe), candidates)
}

impl CliAgentDispatcher {
    /// Construct a production [`CliAgentDispatcher`] using installed-agent discovery.
    #[must_use]
    pub fn new() -> Self {
        let discovery = Arc::new(default_agent_discovery());
        Self {
            runner: Arc::new(CliAgentRunner::new(discovery)),
        }
    }
}

impl Default for CliAgentDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentDispatcher for CliAgentDispatcher {
    fn dispatch<'a>(
        &'a self,
        action: &'a Action,
        prompt: &'a str,
        selection: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        let runner = Arc::clone(&self.runner);
        let agent_id = action.param_str("agent");
        if action.param_str("mode") == "handoff" {
            let action = action.clone();
            let prompt = prompt.to_owned();
            return Box::pin(async move {
                // Waiting on a terminal or Explorer must not block other actions
                // or the task that handles a late Cancel.
                let result = tokio::task::spawn_blocking(move || {
                    std::env::home_dir()
                        .ok_or_else(|| "Couldn't find your home folder.".to_owned())
                        .and_then(|home| {
                            ow_automation::actions::agents::handoff(
                                &action,
                                &prompt,
                                &home,
                                ow_platform::launch::handler_available,
                                ow_platform::launch::open_agent_link,
                                launch_agent_terminal,
                            )
                        })
                })
                .await
                .unwrap_or_else(|_| Err("Couldn't open the agent session.".into()));
                ActionOutcome {
                    ok: result.is_ok(),
                    message: result.unwrap_or_else(|message| message),
                    output: None,
                    output_target: ActionOutput::None,
                    copied_fallback: false,
                    stopped: false,
                }
            });
        }
        let model = action.param_str("model");
        let output_target = action.output_target();
        let full_prompt = prompt_with_selection(prompt, selection);

        Box::pin(async move {
            let outcome = quick_answer(
                runner.as_ref(),
                if agent_id.is_empty() {
                    "claude_code"
                } else {
                    &agent_id
                },
                full_prompt,
                model,
                Duration::from_secs(120),
            )
            .await;
            ActionOutcome {
                ok: outcome.ok,
                message: if outcome.ok {
                    String::new()
                } else {
                    outcome.error
                },
                output: (!outcome.text.trim().is_empty()).then_some(outcome.text),
                output_target: if outcome.ok {
                    output_target
                } else {
                    ActionOutput::None
                },
                copied_fallback: false,
                stopped: outcome.canceled,
            }
        })
    }
}

async fn probe_terminal_program(
    agent: &str,
    candidates: Vec<PathBuf>,
    probe: Arc<dyn ow_ai::agents::ProcessProbe>,
) -> Result<(PathBuf, bool), String> {
    let [native, scripts] = ow_automation::actions::agents::terminal_candidates(candidates);
    let mut error = format!(
        "{} isn't installed.",
        ow_automation::actions::agent_display_name(agent)
    );
    for (group, script) in [(native, false), (scripts, true)] {
        if group.is_empty() {
            continue;
        }
        let discovery = AgentDiscovery::with_candidates(
            Arc::clone(&probe),
            BTreeMap::from([(agent.to_owned(), group)]),
        );
        if let Some(installed) = discovery.find_agent(agent).await {
            if installed.problem.is_empty() {
                return Ok((installed.path, script));
            }
            error = installed.problem;
        }
    }
    Err(error)
}

fn launch_agent_terminal(
    agent: &str,
    args: &[String],
    folder: &std::path::Path,
) -> Result<(), String> {
    // The handoff runs on a blocking worker. Probe only when the app did not
    // take this request and only for the agent the user selected.
    let (path, script) = tokio::runtime::Handle::current().block_on(probe_terminal_program(
        agent,
        ow_platform::launch::installed_agent_candidates(agent),
        Arc::new(OsProcessProbe),
    ))?;
    let command = if script {
        let node = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("node.exe"))
            .find(|p| p.is_file());
        // Unknown scripts reach only the platform's .exe-only validator, which
        // can explain why that install cannot be launched safely.
        ow_automation::actions::npm_shim_command(&path, node.as_deref())
            .unwrap_or_else(|| vec![path])
    } else {
        vec![path]
    };
    let mut argv: Vec<_> = command
        .iter()
        .map(|p| p.to_str().map(str::to_owned).ok_or("Invalid agent path."))
        .collect::<Result<_, _>>()?;
    argv.extend_from_slice(args);
    ow_platform::launch::open_terminal(&argv, folder)
}

#[cfg(test)]
#[tokio::test]
async fn agent_terminal_uses_only_a_working_executable_and_skips_broken_installs() {
    use ow_ai::agents::{FakeProcessProbe, ProbeOutput};
    let probe = Arc::new(FakeProcessProbe::new());
    let register = |file: &str, version: &str| {
        probe.register(
            file,
            vec!["--version".into()],
            ProbeOutput {
                exit_code: Some(0),
                stdout: version.into(),
                stderr: String::new(),
            },
        );
    };
    let candidates = vec![PathBuf::from("shim.cmd"), PathBuf::from("native.exe")];
    register("shim.cmd", "codex-cli 0.200.0");
    register("native.exe", "codex-cli 0.1.0");
    let fallback = probe_terminal_program("codex", candidates.clone(), probe.clone())
        .await
        .unwrap();
    assert_eq!(fallback, (PathBuf::from("shim.cmd"), true));
    register("native.exe", "codex-cli 0.162.1");
    let preferred = probe_terminal_program("codex", candidates, probe.clone())
        .await
        .unwrap();
    assert_eq!(preferred, (PathBuf::from("native.exe"), false));
}

/// What to ask an agent, with the text the user had selected.
pub(crate) fn prompt_with_selection(prompt: &str, selection: Option<&str>) -> String {
    match selection.filter(|s| !s.trim().is_empty()) {
        Some(sel) => format!("{prompt}\n\n<context source=\"OpenWhisper\">\n{sel}\n</context>"),
        None => prompt.to_owned(),
    }
}

/// Whether a coding agent's program is on this computer. Doesn't start it.
pub(crate) fn agent_is_on_path(spec: &ow_ai::agents::AgentSpec) -> bool {
    !ow_platform::launch::installed_agent_candidates(spec.id).is_empty()
}

/// Programs that may be Python on this computer. The caller checks that they are.
pub(crate) fn pythons_on_path() -> Vec<String> {
    ["python3", "python", "py"]
        .iter()
        .filter_map(|name| find_executable_on_path(name))
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 5. ow_audio::AudioBackend (Mic + Loopback) -> ow_meeting::capture::MeetingAudioPort
// ---------------------------------------------------------------------------

/// Bridges the device watchdog to the meeting's persistent broadcast feed.
pub struct CpalMeetingAudioPort {
    backend: Arc<dyn AudioBackend>,
    tx: broadcast::Sender<AudioFrame>,
    system_audio: Mutex<SystemAudioPolicy>,
    input_priority: Mutex<Vec<ow_audio::DeviceKey>>,
    capture: Mutex<Option<MeetingCapture>>,
}

impl CpalMeetingAudioPort {
    #[must_use]
    pub fn new(backend: Arc<dyn AudioBackend>) -> Self {
        let (tx, _) = broadcast::channel(512);
        Self {
            backend,
            tx,
            system_audio: Mutex::new(SystemAudioPolicy::Optional),
            input_priority: Mutex::new(Vec::new()),
            capture: Mutex::new(None),
        }
    }

    pub fn set_input_priority(&self, priority: Vec<ow_audio::DeviceKey>) {
        *self
            .input_priority
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = priority;
    }

    pub fn set_capture_system_audio(&self, enabled: bool) {
        self.set_system_audio_policy(SystemAudioPolicy::optional(enabled));
    }

    pub(crate) fn set_system_audio_policy(&self, policy: SystemAudioPolicy) {
        *self
            .system_audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
    }

    fn system_audio_policy(&self) -> SystemAudioPolicy {
        *self
            .system_audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn capture_system_audio(&self) -> bool {
        self.system_audio_policy() != SystemAudioPolicy::Disabled
    }

    fn session(&self) -> std::sync::MutexGuard<'_, Option<MeetingCapture>> {
        self.capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl MeetingAudioPort for CpalMeetingAudioPort {
    fn system_audio_required(&self) -> bool {
        self.system_audio_policy() == SystemAudioPolicy::Required
    }

    fn start(&self) -> MeetingResult<()> {
        let mut session = self.session();
        session.take();
        let priority = self
            .input_priority
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tx = self.tx.clone();
        let capture = MeetingCapture::start_with_policy(
            self.backend.clone(),
            priority,
            self.system_audio_policy(),
            mix_loopback_to_mono,
            move |kind, samples_16k, elapsed| {
                let channel = match kind {
                    DeviceKind::Input => AudioChannel::Me,
                    DeviceKind::Loopback => AudioChannel::Others,
                };
                let duration = samples_16k.len() as f64 / f64::from(TARGET_SAMPLE_RATE_HZ);
                let end_s = elapsed.as_secs_f64().max(duration);
                let _ = tx.send(AudioFrame {
                    channel,
                    samples_16k,
                    start_s: end_s - duration,
                    end_s,
                });
            },
        )
        .map_err(|e| match e {
            CaptureStartError::SystemAudioUnavailable => MeetingError::SystemAudioUnavailable,
            CaptureStartError::Capture(message) => MeetingError::Capture(message),
        })?;
        *session = Some(capture);
        Ok(())
    }

    fn prepare_pause(&self, paused: bool) -> MeetingResult<Box<dyn FnOnce() + '_>> {
        // Hold the session slot, never the callback's audio buffer lock.
        let capture = self.session();
        if capture.is_none() {
            return Err(MeetingError::Capture("No active meeting capture.".into()));
        }
        Ok(Box::new(move || {
            capture
                .as_ref()
                .expect("capture slot is locked")
                .pause(paused);
        }))
    }

    fn stop(&self) -> MeetingResult<()> {
        self.session().take();
        Ok(())
    }

    fn set_mic_private(&self, private: bool) {
        if let Some(session) = self.session().as_ref() {
            session.set_mic_private(private);
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<AudioFrame> {
        self.tx.subscribe()
    }

    fn health(&self) -> CaptureHealth {
        let session = self.session();
        let Some(capture) = session.as_ref() else {
            return CaptureHealth::default();
        };
        let (mic, system) = capture.health();
        let mut health = CaptureHealth {
            mic_active: mic.active,
            loopback_active: system.active,
            mic_device: mic.device,
            loopback_device: system.device,
            mic_rms: mic.rms,
            loopback_rms: system.rms,
            mic_receiving: mic.receiving,
            loopback_receiving: system.receiving,
            mic_signal_windows: mic.signal_windows,
            loopback_signal_windows: system.signal_windows,
            mic_source_generation: mic.generation,
            loopback_source_generation: system.generation,
            ..Default::default()
        };
        health.warning = health.gap_message(capture.system_enabled, mic.stalled, system.stalled);
        health
    }
}

// ---------------------------------------------------------------------------
// 6. Command Mode Caret & Selection Ports
// ---------------------------------------------------------------------------

/// Bridges `ow_platform::focus::FocusContextPort` into `ow_ai::command::CaretContextPort`.
pub struct PlatformCaretContextPort {
    focus: Arc<dyn FocusContextPort>,
    capture: ow_platform::context_capture::ContextCapture,
    prefs: ow_core::settings::PasteFocusSettings,
}

impl PlatformCaretContextPort {
    #[must_use]
    pub fn new(
        focus: Arc<dyn FocusContextPort>,
        capture: ow_platform::context_capture::ContextCapture,
        prefs: ow_core::settings::PasteFocusSettings,
    ) -> Self {
        Self {
            focus,
            capture,
            prefs,
        }
    }
}

#[async_trait]
impl CaretContextPort for PlatformCaretContextPort {
    async fn capture_focus(&self) -> Option<AiFocusSnapshot> {
        let focus = Arc::clone(&self.focus);
        let capture = self.capture.clone();
        let prefs = self.prefs.clone();
        let (snap, excluded) = tokio::task::spawn_blocking(move || {
            let target = focus.capture_focus().ok()??;
            let excluded = ow_platform::context_capture::excluded(&target, &prefs);
            let snap = capture
                .request(focus, &target, &prefs, true)
                .and_then(|pending| pending.finish())
                .unwrap_or_else(|| ow_platform::context_capture::identity_only(target));
            Some((snap, excluded))
        })
        .await
        .ok()??;
        let is_password = snap
            .caret_context
            .as_ref()
            .is_some_and(|c| c.is_password_field);
        let text_before = snap
            .caret_context
            .as_ref()
            .and_then(|c| c.before_caret.clone());
        let text_after = snap
            .caret_context
            .as_ref()
            .and_then(|c| c.after_caret.clone());
        Some(AiFocusSnapshot {
            identity: Some(FocusIdentity {
                app_id: snap.app_id,
                app_name: snap.app_name,
                window_title: (!snap.window_title.is_empty()).then_some(snap.window_title),
                is_self: snap.is_self,
            }),
            text_before,
            text_after,
            selected_text: snap.selected_text,
            is_password_field: is_password,
            is_excluded_app: excluded,
        })
    }
}

/// Bridges `ow_platform::{ClipboardPort, SyntheticKeysPort}` into `ow_ai::command::ClipboardSelectionPort`.
pub struct PlatformClipboardSelectionPort {
    focus: Arc<dyn FocusContextPort>,
    prefs: ow_core::settings::PasteFocusSettings,
    clipboard: Arc<dyn ClipboardPort>,
    keys: Arc<dyn SyntheticKeysPort>,
}

impl PlatformClipboardSelectionPort {
    #[must_use]
    pub fn new(
        clipboard: Arc<dyn ClipboardPort>,
        keys: Arc<dyn SyntheticKeysPort>,
        focus: Arc<dyn FocusContextPort>,
        prefs: ow_core::settings::PasteFocusSettings,
    ) -> Self {
        Self {
            clipboard,
            keys,
            focus,
            prefs,
        }
    }
}

#[async_trait]
impl ClipboardSelectionPort for PlatformClipboardSelectionPort {
    async fn modifiers_still_held(&self) -> bool {
        self.keys.modifiers_held()
    }

    async fn capture_selection_via_copy(&self) -> Option<String> {
        let clipboard = Arc::clone(&self.clipboard);
        let keys = Arc::clone(&self.keys);
        let focus = Arc::clone(&self.focus);
        let prefs = self.prefs.clone();
        tokio::task::spawn_blocking(move || {
            // Recheck exclusions even if the accessibility request timed out.
            let target = focus.capture_focus().ok()??;
            if target.is_self
                || ow_platform::focus::is_terminal(&target)
                || ow_platform::context_capture::excluded(&target, &prefs)
                || target.caret_context.is_some_and(|c| c.is_password_field)
            {
                return None;
            }
            let prior = clipboard.snapshot().ok();
            let before_seq = clipboard.sequence_number();
            if keys.send_copy().is_err() {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(90));
            let after_seq = clipboard.sequence_number();
            let text = if before_seq.is_some() && before_seq == after_seq {
                Some(String::new())
            } else {
                clipboard
                    .read_text()
                    .ok()
                    .flatten()
                    .or_else(|| Some(String::new()))
            };
            if let Some(snap) = prior {
                let _ = clipboard.restore_snapshot(&snap);
            }
            text
        })
        .await
        .ok()
        .flatten()
    }
}

// ---------------------------------------------------------------------------
// 7. Native File Picker Port (for real filesystem paths in UploadPage)
// ---------------------------------------------------------------------------

/// Injectable OS file-picker port returning selected local filesystem paths.
pub trait FilePickerPort: Send + Sync {
    fn pick_audio_video_files(&self) -> Result<Vec<PathBuf>, String>;

    /// Choose one folder; `None` when the user cancels.
    fn pick_folder(&self) -> Result<Option<PathBuf>, String>;
    fn pick_export_destination(
        &self,
        _suggested: &str,
        _extension: &str,
    ) -> Result<Option<PathBuf>, String> {
        Err("No file chooser is available.".into())
    }
    fn pick_log_destination(&self, _suggested: &str) -> Result<Option<PathBuf>, String> {
        Err("No file chooser is available.".into())
    }
}

/// Run a dialog command that prints the chosen path, and prints nothing when canceled.
pub fn pick_action_program() -> Result<Option<String>, String> {
    Ok(
        pick_single_file("Programs (*.exe)|*.exe|All files (*.*)|*.*")?
            .map(|p| p.to_string_lossy().into_owned()),
    )
}

pub fn pick_plugin_file() -> Result<Option<String>, String> {
    Ok(
        pick_single_file("Python plugins (*.py)|*.py|All files (*.*)|*.*")?
            .map(|p| p.to_string_lossy().into_owned()),
    )
}

pub fn pick_backup_archive() -> Result<Option<String>, String> {
    Ok(
        pick_single_file("RustyWhisper backups (*.owbackup)|*.owbackup|All files (*.*)|*.*")?
            .map(|p| p.to_string_lossy().into_owned()),
    )
}

pub fn pick_walkthrough_wav() -> Result<Option<PathBuf>, String> {
    pick_single_file("WAV recordings (*.wav)|*.wav")
}

pub fn pick_speech_model_file() -> Result<Option<PathBuf>, String> {
    pick_single_file("Speech models (*.gguf)|*.gguf")
}

fn pick_single_file(filter: &'static str) -> Result<Option<PathBuf>, String> {
    if cfg!(target_os = "windows") {
        let script = concat!(
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; ",
            "Add-Type -AssemblyName System.Windows.Forms; ",
            "$d = New-Object System.Windows.Forms.OpenFileDialog; ",
            "$d.Filter = '{filter}'; ",
            "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileName }"
        );
        let script = script.replace("{filter}", filter);
        run_folder_dialog("powershell", &["-NoProfile", "-STA", "-Command", &script])
    } else if cfg!(target_os = "macos") {
        run_folder_dialog("osascript", &["-e", "POSIX path of (choose file)"])
    } else if find_executable_on_path("zenity").is_some() {
        run_folder_dialog("zenity", &["--file-selection"])
    } else {
        run_folder_dialog("kdialog", &["--getopenfilename", "."])
    }
}

/// Command for a helper that shows a dialog. The flag hides its console, not the dialog.
fn dialog_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn run_folder_dialog(program: &str, args: &[&str]) -> Result<Option<PathBuf>, String> {
    let out = dialog_command(program)
        .args(args)
        .output()
        .map_err(|err| format!("Could not open the folder picker: {err}"))?;
    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen)))
}

/// Production cross-platform file picker invoking standard desktop dialog tools
/// (`zenity`/`kdialog` on Linux, `osascript` on macOS, PowerShell `OpenFileDialog` on Windows)
/// without pulling heavy native GUI bindings into headless builds.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsFilePicker;

fn choose_destination(suggested: &str, extension: Option<&str>) -> Result<Option<PathBuf>, String> {
    let (title, filter) = match extension {
        None => (
            "Export RustyWhisper Logs",
            "Text files (*.txt)|*.txt|Log files (*.log)|*.log|All files (*.*)|*.*",
        ),
        Some("png") => ("Save screenshot", "PNG (*.png)|*.png"),
        Some("pdf") => ("Save PDF", "PDF (*.pdf)|*.pdf"),
        Some("md") => ("Save Markdown", "Markdown (*.md)|*.md"),
        Some("html") => ("Save HTML", "HTML (*.html)|*.html"),
        Some("txt") => ("Save text", "Text (*.txt)|*.txt"),
        Some("json") => ("Save JSON", "JSON (*.json)|*.json"),
        Some("csv") => ("Save CSV", "CSV (*.csv)|*.csv"),
        Some("srt") => ("Save subtitles", "SubRip (*.srt)|*.srt"),
        Some("vtt") => ("Save subtitles", "WebVTT (*.vtt)|*.vtt"),
        Some("zip") => ("Save archive", "ZIP (*.zip)|*.zip"),
        Some("owbackup") => (
            "Create RustyWhisper backup",
            "RustyWhisper backups (*.owbackup)|*.owbackup|All files (*.*)|*.*",
        ),
        _ => return Err("Unsupported export format.".into()),
    };
    let suggestion = std::path::Path::new(suggested);
    let filename = suggestion
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(suggested);
    let directory = suggestion
        .parent()
        .and_then(|dir| dir.to_str())
        .unwrap_or_default();
    let mut command = if cfg!(windows) {
        let script = concat!(
            "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; ",
            "Add-Type -AssemblyName System.Windows.Forms; ",
            "$d=New-Object System.Windows.Forms.SaveFileDialog; ",
            "$d.Title=$env:OW_SAVE_TITLE; $d.FileName=$env:OW_SAVE_FILENAME; ",
            "if ($env:OW_SAVE_DIRECTORY) { $d.InitialDirectory=$env:OW_SAVE_DIRECTORY }; ",
            "$d.Filter=$env:OW_SAVE_FILTER; $d.DefaultExt=$env:OW_SAVE_EXTENSION; ",
            "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileName }"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-STA", "-Command", script])
            .env("OW_SAVE_TITLE", title)
            .env("OW_SAVE_FILTER", filter)
            .env("OW_SAVE_EXTENSION", extension.unwrap_or("txt"))
            .env("OW_SAVE_FILENAME", filename)
            .env("OW_SAVE_DIRECTORY", directory);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("osascript");
        let script = r#"on run argv
try
    set proposed to item 1 of argv
    set caption to item 2 of argv
    if (item 3 of argv) is "" then
        return POSIX path of (choose file name with prompt caption default name proposed)
    end if
    set baseFolder to POSIX file (item 3 of argv) as alias
    return POSIX path of (choose file name with prompt caption default name proposed default location baseFolder)
on error number -128
    return ""
end try
end run"#;
        cmd.args(["-e", script, filename, title, directory]);
        cmd
    } else if find_executable_on_path("zenity").is_some() {
        let mut cmd = Command::new("zenity");
        cmd.args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title",
            title,
            "--filename",
            suggested,
        ]);
        if extension == Some("owbackup") {
            cmd.args([
                "--file-filter=RustyWhisper backups | *.owbackup",
                "--file-filter=All files | *",
            ]);
        }
        cmd
    } else {
        let mut cmd = Command::new("kdialog");
        cmd.args(["--title", title, "--getsavefilename", suggested]);
        if extension == Some("owbackup") {
            cmd.arg("RustyWhisper backups (*.owbackup);;All files (*)");
        }
        cmd
    };
    let result = command
        .output()
        .map_err(|e| format!("Could not open the save dialog. {e}"))?;
    if !result.status.success() {
        return if cfg!(target_os = "linux") && result.status.code() == Some(1) {
            Ok(None)
        } else {
            Err("Could not choose a save destination.".into())
        };
    }
    let chosen =
        String::from_utf8(result.stdout).map_err(|_| "The selected path is not valid UTF-8.")?;
    let file = chosen.trim_end_matches(['\r', '\n']);
    if file.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(file);
    if let Some(ext) = extension {
        return checked_export_path(path, ext).map(Some);
    }
    Ok(Some(path))
}

// The chooser asks about overwrites for the exact selected path. Never append
// a suffix and silently replace a different existing file.
fn checked_export_path(mut path: PathBuf, ext: &str) -> Result<PathBuf, String> {
    if path.extension().is_none() {
        path.set_extension(ext);
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err(format!(
                "That .{ext} file exists. Select it to confirm replacement."
            ));
        }
    }
    if !path
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
    {
        return Err(format!("Choose a file ending in .{ext}."));
    }
    Ok(path)
}

impl FilePickerPort for OsFilePicker {
    fn pick_export_destination(
        &self,
        suggested: &str,
        extension: &str,
    ) -> Result<Option<PathBuf>, String> {
        choose_destination(suggested, Some(extension))
    }

    fn pick_log_destination(&self, suggested: &str) -> Result<Option<PathBuf>, String> {
        choose_destination(suggested, None)
    }

    fn pick_folder(&self) -> Result<Option<PathBuf>, String> {
        if cfg!(target_os = "windows") {
            let script = concat!(
                "[Console]::OutputEncoding = [Text.Encoding]::UTF8; ",
                "Add-Type -AssemblyName System.Windows.Forms; ",
                "$d = New-Object System.Windows.Forms.FolderBrowserDialog; ",
                "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.SelectedPath }"
            );
            run_folder_dialog("powershell", &["-NoProfile", "-STA", "-Command", script])
        } else if cfg!(target_os = "macos") {
            run_folder_dialog("osascript", &["-e", "POSIX path of (choose folder)"])
        } else if find_executable_on_path("zenity").is_some() {
            run_folder_dialog("zenity", &["--file-selection", "--directory"])
        } else {
            run_folder_dialog("kdialog", &["--getexistingdirectory", "."])
        }
    }

    fn pick_audio_video_files(&self) -> Result<Vec<PathBuf>, String> {
        #[cfg(target_os = "windows")]
        {
            let script = concat!(
                "Add-Type -AssemblyName System.Windows.Forms; ",
                "$d = New-Object System.Windows.Forms.OpenFileDialog; ",
                "$d.Multiselect = $true; ",
                "$d.Filter = 'Audio & Video|*.wav;*.mp3;*.m4a;*.flac;*.ogg;*.mp4;*.mkv;*.webm|All Files|*.*'; ",
                "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileNames -join \"`n\" }"
            );
            let out = dialog_command("powershell")
                .args(["-NoProfile", "-STA", "-Command", script])
                .output()
                .map_err(|e| format!("failed to launch file dialog: {e}"))?;
            if !out.status.success() {
                return Ok(Vec::new());
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            Ok(stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect())
        }
        #[cfg(target_os = "macos")]
        {
            let script = "set chosen to choose file with prompt \"Select audio or video files\" with multiple selections allowed\nset out to \"\"\nrepeat with f in chosen\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out";
            let out = Command::new("osascript")
                .args(["-e", script])
                .output()
                .map_err(|e| format!("failed to launch macOS file dialog: {e}"))?;
            if !out.status.success() {
                return Ok(Vec::new());
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            Ok(stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect())
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            if find_executable_on_path("zenity").is_some() {
                let out = Command::new("zenity")
                    .args([
                        "--file-selection",
                        "--multiple",
                        "--separator=\n",
                        "--title=Select audio or video files",
                        "--file-filter=Audio & Video | *.wav *.mp3 *.m4a *.flac *.ogg *.mp4 *.mkv *.webm",
                    ])
                    .output()
                    .map_err(|e| format!("failed to launch zenity: {e}"))?;
                if !out.status.success() {
                    return Ok(Vec::new());
                }
                let stdout = String::from_utf8_lossy(&out.stdout);
                return Ok(stdout
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect());
            }
            if find_executable_on_path("kdialog").is_some() {
                let out = Command::new("kdialog")
                    .args([
                        "--getopenfilename",
                        ".",
                        "*.wav *.mp3 *.m4a *.flac *.ogg *.mp4 *.mkv *.webm|Audio & Video",
                        "--multiple",
                        "--separate-output",
                    ])
                    .output()
                    .map_err(|e| format!("failed to launch kdialog: {e}"))?;
                if !out.status.success() {
                    return Ok(Vec::new());
                }
                let stdout = String::from_utf8_lossy(&out.stdout);
                return Ok(stdout
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect());
            }
            Ok(Vec::new())
        }
    }
}

/// Deterministic fake [`FilePickerPort`] for headless E2E tests.
#[derive(Debug, Default)]
pub struct FakeFilePicker {
    paths: Mutex<Vec<PathBuf>>,
}

impl FakeFilePicker {
    #[must_use]
    pub fn with_paths(paths: Vec<PathBuf>) -> Self {
        Self {
            paths: Mutex::new(paths),
        }
    }

    pub fn set_paths(&self, paths: Vec<PathBuf>) {
        *self
            .paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = paths;
    }
}

impl FilePickerPort for FakeFilePicker {
    fn pick_export_destination(
        &self,
        _suggested: &str,
        extension: &str,
    ) -> Result<Option<PathBuf>, String> {
        self.pick_audio_video_files()?
            .into_iter()
            .next()
            .map(|p| checked_export_path(p, extension))
            .transpose()
    }

    fn pick_log_destination(&self, _suggested: &str) -> Result<Option<PathBuf>, String> {
        Ok(self.pick_audio_video_files()?.into_iter().next())
    }

    fn pick_folder(&self) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }

    fn pick_audio_video_files(&self) -> Result<Vec<PathBuf>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }
}

// ---------------------------------------------------------------------------
#[cfg(test)]
#[test]
fn export_extensions_cannot_bypass_overwrite_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("meeting");
    let png = base.with_extension("png");
    assert_eq!(checked_export_path(base.clone(), "png").unwrap(), png);
    std::fs::write(&png, b"original").unwrap();
    assert!(checked_export_path(base, "png").is_err());
    assert!(checked_export_path(png.clone(), "pdf").is_err());
    assert_eq!(checked_export_path(png.clone(), "png").unwrap(), png);
    assert_eq!(std::fs::read(png).unwrap(), b"original");
}

// 8. Audio Upload Decoding (WAV native + FFmpeg CLI fallback for MP3/M4A/etc.)
// ---------------------------------------------------------------------------

pub fn probe_upload_file(path: &std::path::Path) -> Result<ow_audio::media::MediaInfo, String> {
    let tools = ow_platform::launch::media_tools();
    ow_audio::media::probe_for_upload(path, tools.ffprobe.as_deref(), tools.ffmpeg.is_some())
}

/// A paired device supplies bytes only. The wire crate owns the temporary file.
pub struct HostMediaDecoder;

impl ow_remote::file_decode::MediaDecoder for HostMediaDecoder {
    fn probe(&self, path: &std::path::Path) -> Result<(f64, u32, u16), String> {
        let info = probe_upload_file(path)?;
        Ok((info.duration_sec, info.sample_rate, info.channels))
    }

    fn decode(
        &self,
        path: &std::path::Path,
        cancel: &ow_engine::CancellationToken,
        window: &mut ow_remote::file_decode::WindowSink<'_>,
    ) -> Result<f64, String> {
        ow_audio::media::decode_media(
            path,
            media_decoder().as_deref(),
            ow_audio::media::DecodeMode::SpeechWindows,
            || cancel.is_canceled(),
            |part| window(part.start_secs, &part.samples),
        )
    }
}

pub fn media_decoder() -> Option<PathBuf> {
    ow_platform::launch::media_tools().ffmpeg
}

// ---------------------------------------------------------------------------
// 9. Installed CLI Agent Discovery & Base64 Helpers
// ---------------------------------------------------------------------------

/// Probe all known CLI agent specs (`claude_code`, `codex`, `opencode`) using an explicit
/// [`AgentDiscovery`] instance (enables deterministic probing in headless tests).
#[must_use]
pub fn discover_installed_agents_with(
    discovery: Arc<AgentDiscovery>,
) -> Vec<crate::phase8_dtos::InstalledAgentInfo> {
    let probed: BTreeMap<String, Option<ow_ai::agents::InstalledAgent>> =
        crate::controller::run_future_sync(async move {
            let mut checks = tokio::task::JoinSet::new();
            for spec in ow_ai::agents::AGENT_SPECS {
                let discovery = Arc::clone(&discovery);
                checks.spawn(
                    async move { (spec.id.to_owned(), discovery.probe_agent(spec.id).await) },
                );
            }
            let mut out = BTreeMap::new();
            while let Some(check) = checks.join_next().await {
                out.extend(check);
            }
            out
        })
        .unwrap_or_default();

    ow_ai::agents::AGENT_SPECS
        .iter()
        .map(|spec| {
            let agent = probed.get(spec.id).and_then(|v| v.as_ref());
            let available = agent.is_some_and(|a| a.problem.is_empty());
            let version = agent
                .map(|a| a.version.clone())
                .filter(|v| !v.trim().is_empty());
            let models: Vec<String> = match spec.id {
                "claude_code" => vec![
                    "claude-sonnet-4-5".to_owned(),
                    "claude-haiku-4-5".to_owned(),
                ],
                "codex" => vec!["gpt-5-mini".to_owned(), "gpt-5".to_owned()],
                _ => vec!["default".to_owned()],
            };
            crate::phase8_dtos::InstalledAgentInfo {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                available,
                signed_in: agent.and_then(|a| a.signed_in),
                version,
                models,
            }
        })
        .collect()
}

/// Probe supported CLI agents from PATH and known installer directories.
#[must_use]
pub fn discover_installed_agents_list() -> Vec<crate::phase8_dtos::InstalledAgentInfo> {
    let discovery = Arc::new(default_agent_discovery());
    discover_installed_agents_with(discovery)
}

/// Encode raw bytes as standard RFC 4648 base64.
#[must_use]
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode standard RFC 4648 base64 (stripping optional `data:...;base64,` prefix and whitespace).
pub fn decode_base64(raw: &str) -> Result<Vec<u8>, String> {
    let payload = raw
        .trim()
        .split_once("base64,")
        .map_or(raw.trim(), |(_, rest)| rest);
    let mut vals: Vec<u8> = Vec::with_capacity(payload.len());
    for b in payload.bytes() {
        match b {
            b'A'..=b'Z' => vals.push(b - b'A'),
            b'a'..=b'z' => vals.push(b - b'a' + 26),
            b'0'..=b'9' => vals.push(b - b'0' + 52),
            b'+' => vals.push(62),
            b'/' => vals.push(63),
            b'=' => vals.push(64),
            b' ' | b'\n' | b'\r' | b'\t' => {}
            _ => return Err("invalid base64 character".to_owned()),
        }
    }
    if !vals.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_owned());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for &[a, b, c, d] in vals.as_chunks::<4>().0 {
        if a == 64 || b == 64 {
            return Err("invalid base64 padding".to_owned());
        }
        out.push((a << 2) | (b >> 4));
        if c != 64 {
            out.push(((b & 0x0f) << 4) | (c >> 2));
        }
        if d != 64 {
            if c == 64 {
                return Err("invalid base64 padding".to_owned());
            }
            out.push(((c & 0x03) << 6) | d);
        }
    }
    Ok(out)
}
