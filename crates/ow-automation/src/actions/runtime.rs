//! Action execution runtime dispatching all OpenWhisper action kinds with consent,
//! program-words safety enforcement, clipboard fallback, and `action.ran` event publication
//! (`services/actions/runtime.py`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_core::{AppEvent, AppSettings, EventAppInfo, JobId, JobSource};
use serde_json::Value;
use uuid::Uuid;

use crate::actions::catalog::{
    Action, ActionKind, ActionOutput, CLAUDE_APP_TEXT_MAX, HOST_ASK_ONLY, action_secret_name,
    build_webhook_action_payload, expand_link_template, find_action, link_scheme,
    prompt_with_context,
};
use crate::actions::consent::{ActionConsentGate, ConsentDecision, build_action_disclosure};
use crate::hooks::event_bus::{
    EventBus, LABEL_CLAUDE_CHANNEL, LABEL_MCP_EVENTS, LABEL_PROGRAMS, LABEL_SSE, LABEL_WEBHOOKS,
};
use crate::hooks::programs::{ProgramLauncher, ProgramSpec, process_child_env};
use crate::hooks::signing::new_secret;
use crate::hooks::webhooks::{
    BoxFuture, HttpTransport, MAX_REPLY_BYTES, SecretStore, WEBHOOK_TIMEOUT_SECS, post_signed_reply,
};
use crate::permissions::{Permission, is_granted};

pub const MISSING_ACTION_MESSAGE: &str = "That action no longer exists";
pub const DISABLED_ACTION_MESSAGE: &str = "That action is turned off";
pub const NO_CHANNEL_LISTENER_MESSAGE: &str = "No Claude Code session is listening";
pub const NO_SCRIPTS_LISTENER_MESSAGE: &str = "Nothing is listening for your scripts";
pub const PROGRAM_WORDS_REFUSED_MESSAGE: &str =
    "Words from a program need \u{201c}Send words to my coding agents\u{201d}";

// ---------------------------------------------------------------------------
// Injectable side-effect ports (LinkOpener, ClipboardSink, AgentDispatcher)
// ---------------------------------------------------------------------------

/// Port for opening expanded URIs (`OpenUrl` actions).
pub trait LinkOpener: Send + Sync {
    fn open_url(&self, uri: &str) -> Result<(), String>;
}

/// Port for writing text to the system clipboard (`CopyOnly` and failure fallbacks).
pub trait ClipboardSink: Send + Sync {
    fn copy_text(&self, text: &str) -> Result<(), String>;
    fn copy_rich(&self, text: &str, _html: Option<&str>) -> Result<(), String> {
        self.copy_text(text)
    }
}

/// A named host and a dispatcher restricted to this pairing for the entire approval.
pub struct PairedAgent {
    pub computer: String,
    pub dispatcher: Arc<dyn AgentDispatcher>,
}

/// Port for running installed coding agent handoffs or headless `ask` prompts.
pub trait AgentDispatcher: Send + Sync {
    fn paired_agent(&self) -> Result<PairedAgent, String> {
        Err("Pair a computer before asking its coding agent.".into())
    }

    fn dispatch<'a>(
        &'a self,
        action: &'a Action,
        prompt: &'a str,
        selection: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome>;
}

/// Recording fake [`LinkOpener`] for tests.
#[derive(Debug, Default, Clone)]
pub struct FakeLinkOpener {
    opened: Arc<Mutex<Vec<String>>>,
    fail_with: Arc<Mutex<Option<String>>>,
}

impl FakeLinkOpener {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_failure(&self, err: Option<String>) {
        *self.fail_with.lock().expect("link fail lock") = err;
    }

    #[must_use]
    pub fn opened_urls(&self) -> Vec<String> {
        self.opened.lock().expect("opened urls lock").clone()
    }
}

impl LinkOpener for FakeLinkOpener {
    fn open_url(&self, uri: &str) -> Result<(), String> {
        if let Some(err) = self.fail_with.lock().expect("link fail lock").clone() {
            return Err(err);
        }
        self.opened
            .lock()
            .expect("opened urls lock")
            .push(uri.to_owned());
        Ok(())
    }
}

/// Recording fake [`ClipboardSink`] for tests.
#[derive(Debug, Default, Clone)]
pub struct FakeClipboardSink {
    copied: Arc<Mutex<Vec<String>>>,
}

impl FakeClipboardSink {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn copied_texts(&self) -> Vec<String> {
        self.copied.lock().expect("clipboard lock").clone()
    }
}

impl ClipboardSink for FakeClipboardSink {
    fn copy_text(&self, text: &str) -> Result<(), String> {
        self.copied
            .lock()
            .expect("clipboard lock")
            .push(text.to_owned());
        Ok(())
    }
}

/// Recording fake [`AgentDispatcher`] for tests.
#[derive(Debug, Default, Clone)]
pub struct FakeAgentDispatcher {
    prompts: Arc<Mutex<Vec<(String, String)>>>,
    reply: Arc<Mutex<Option<String>>>,
}

impl FakeAgentDispatcher {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_reply(&self, reply: Option<String>) {
        *self.reply.lock().expect("agent reply lock") = reply;
    }

    #[must_use]
    pub fn recorded_prompts(&self) -> Vec<(String, String)> {
        self.prompts.lock().expect("agent prompts lock").clone()
    }
}

impl AgentDispatcher for FakeAgentDispatcher {
    fn dispatch<'a>(
        &'a self,
        action: &'a Action,
        prompt: &'a str,
        _selection: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        self.prompts
            .lock()
            .expect("agent prompts lock")
            .push((action.id.clone(), prompt.to_owned()));
        let reply = self.reply.lock().expect("agent reply lock").clone();
        let output_target = action.output_target();
        Box::pin(async move {
            ActionOutcome {
                ok: true,
                message: String::new(),
                output: reply,
                output_target,
                copied_fallback: false,
                stopped: false,
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Execution context, outcome, and ActionRuntime
// ---------------------------------------------------------------------------

/// Context for one action execution.
#[derive(Debug, Clone)]
pub struct ActionExecutionContext {
    pub job_id: JobId,
    pub source: JobSource,
    pub text: String,
    /// Words before AI cleanup or transformation. Never the discarded routing prefix.
    pub raw_text: Option<String>,
    pub language: String,
    /// Only for local clipboard delivery of the user's own words.
    pub html: Option<String>,
    pub selection: Option<String>,
    pub app: Option<EventAppInfo>,
    /// `true` when a program supplied or modified the words (`a19-21`).
    pub program_words: bool,
}

impl ActionExecutionContext {
    #[must_use]
    pub fn user_dictated(job_id: impl Into<JobId>, text: impl Into<String>) -> Self {
        Self {
            job_id: job_id.into(),
            source: JobSource::Hotkey,
            text: text.into(),
            raw_text: None,
            language: String::new(),
            html: None,
            selection: None,
            app: None,
            program_words: false,
        }
    }

    pub(super) fn webhook_payload(&self, action: &Action) -> Value {
        build_webhook_action_payload(
            action,
            &self.text,
            self.job_id.as_str(),
            self.raw_text.as_deref(),
            &self.language,
            self.app.as_ref(),
        )
    }

    pub(super) fn agent_prompt(&self, action: &Action) -> String {
        prompt_with_context(
            &self.text,
            self.app.as_ref().map(|app| app.name.as_str()),
            self.selection.as_deref(),
            self.source.is_user_started() && action.param_bool("include_selection"),
            false,
        )
    }
}

/// Desktop-only response delivery. Probes return the response without using these ports.
pub trait ReplySink: Sync {
    fn scratchpad(&self, answer: &str);
    fn paste(&self, answer: &str) -> Result<(), &'static str>;
}

/// Result of executing an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    pub ok: bool,
    pub message: String,
    pub output: Option<String>,
    pub output_target: ActionOutput,
    pub copied_fallback: bool,
    pub stopped: bool,
}

/// Cancellation and irreversible delivery compete for one decision per action.
/// Clones refer to the same run, including while waiting for desktop approval.
#[derive(Clone, Debug)]
pub struct ActionRun {
    phase: tokio::sync::watch::Sender<RunPhase>,
    trial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunPhase {
    Waiting,
    Posted,
    Canceled,
    Delivering,
}

impl Default for ActionRun {
    fn default() -> Self {
        Self {
            phase: tokio::sync::watch::channel(RunPhase::Waiting).0,
            trial: false,
        }
    }
}

impl ActionRun {
    fn transition(&self, next: RunPhase) -> RunPhase {
        let mut previous = RunPhase::Waiting;
        self.phase.send_if_modified(|phase| {
            previous = *phase;
            if !matches!(*phase, RunPhase::Waiting | RunPhase::Posted) {
                return false;
            }
            *phase = next;
            true
        });
        previous
    }

    fn decide(&self, next: RunPhase) -> bool {
        matches!(self.transition(next), RunPhase::Waiting | RunPhase::Posted)
    }

    /// False means a previous cancellation or an irreversible delivery won.
    pub fn cancel(&self) -> bool {
        self.decide(RunPhase::Canceled)
    }

    async fn canceled(&self) {
        let mut rx = self.phase.subscribe();
        let _ = rx.wait_for(|phase| *phase == RunPhase::Canceled).await;
    }
}

struct Pending {
    name: String,
    run: ActionRun,
    claimed: bool,
}

type PendingRuns = Arc<Mutex<BTreeMap<Uuid, Pending>>>;

/// Registers work before it is scheduled. Dropping the worker always unregisters
/// it, including on validation errors and cancellation during desktop consent.
pub struct BackgroundAction {
    id: Uuid,
    pending: PendingRuns,
    pub run: ActionRun,
}

impl Drop for BackgroundAction {
    fn drop(&mut self) {
        self.pending
            .lock()
            .expect("pending actions")
            .remove(&self.id);
    }
}

fn canceled_action() -> ActionOutcome {
    ActionOutcome {
        ok: false,
        message: "Action canceled.".into(),
        output: None,
        output_target: ActionOutput::None,
        copied_fallback: false,
        stopped: true,
    }
}

/// Returns whether program-supplied words are permitted to reach `action` (`a19-21`).
#[must_use]
pub fn program_words_allowed(action: &Action, settings: &AppSettings) -> bool {
    if !action.kind.is_agent_kind() {
        return true;
    }
    is_granted(settings, Permission::AgentPrompts)
}

/// Action execution engine with injectable transports, consent gate, and event bus.
pub struct ActionRuntime {
    pending: PendingRuns,
    transport: Arc<dyn HttpTransport>,
    launcher: Arc<dyn ProgramLauncher>,
    secrets: Arc<dyn SecretStore>,
    links: Arc<dyn LinkOpener>,
    clipboard: Arc<dyn ClipboardSink>,
    agents: Arc<dyn AgentDispatcher>,
    consent: Arc<dyn ActionConsentGate>,
    bus: EventBus,
}

impl ActionRuntime {
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        launcher: Arc<dyn ProgramLauncher>,
        secrets: Arc<dyn SecretStore>,
        links: Arc<dyn LinkOpener>,
        clipboard: Arc<dyn ClipboardSink>,
        agents: Arc<dyn AgentDispatcher>,
        consent: Arc<dyn ActionConsentGate>,
        bus: EventBus,
    ) -> Self {
        Self {
            pending: PendingRuns::default(),
            transport,
            launcher,
            secrets,
            links,
            clipboard,
            agents,
            consent,
            bus,
        }
    }

    fn register(&self, name: &str, trial: bool) -> Result<Uuid, &'static str> {
        let mut pending = self.pending.lock().expect("pending actions");
        if pending.len() >= 8 {
            return Err("Too many actions are still running");
        }
        let id = Uuid::new_v4();
        pending.insert(
            id,
            Pending {
                name: name.trim().to_owned(),
                run: ActionRun {
                    trial,
                    ..ActionRun::default()
                },
                claimed: false,
            },
        );
        Ok(id)
    }

    /// The editor reserves a unique token before dispatch. A navigation that
    /// overtakes the dispatch then prevents the trial from starting at all.
    pub fn reserve_trial(&self, name: &str) -> Result<Uuid, &'static str> {
        self.register(name, true)
    }

    pub fn begin_background(&self, name: &str) -> Result<BackgroundAction, &'static str> {
        let id = self.register(name, false)?;
        self.claim(id, false).ok_or("Action canceled.")
    }

    pub fn begin_trial(&self, id: Uuid) -> Option<BackgroundAction> {
        self.claim(id, true)
    }

    fn claim(&self, id: Uuid, trial: bool) -> Option<BackgroundAction> {
        let mut pending = self.pending.lock().expect("pending actions");
        let item = pending.get_mut(&id)?;
        if item.claimed || item.run.trial != trial {
            return None;
        }
        item.claimed = true;
        Some(BackgroundAction {
            id,
            pending: Arc::clone(&self.pending),
            run: item.run.clone(),
        })
    }

    /// Quiet, scoped cancellation when a Settings editor goes away.
    pub fn cancel_trial(&self, id: Uuid) {
        let mut pending = self.pending.lock().expect("pending actions");
        if let Some(item) = pending.get(&id)
            && item.run.trial
        {
            item.run.cancel();
            if !item.claimed {
                pending.remove(&id);
            }
        }
    }

    /// Called only when neither a recording nor a write-up owns Cancel.
    pub fn cancel_background(&self) -> String {
        let mut pending = self.pending.lock().expect("pending actions");
        let mut stopped = Vec::new();
        let mut late = Vec::new();
        pending.retain(|_, item| {
            match item.run.transition(RunPhase::Canceled) {
                RunPhase::Waiting => stopped.push(item.name.clone()),
                RunPhase::Posted | RunPhase::Delivering => late.push(item.name.clone()),
                RunPhase::Canceled => {}
            }
            item.claimed
        });
        let label = |names: &[String]| match names {
            [name] => name.clone(),
            _ => format!("{} actions", names.len()),
        };
        match (stopped.is_empty(), late.is_empty()) {
            (true, true) if !pending.is_empty() => "Canceling actions…".into(),
            (true, true) => "Nothing to cancel".into(),
            (true, false) => format!("Too late to stop {}", label(&late)),
            (false, true) => format!("Canceled {}", label(&stopped)),
            (false, false) => format!(
                "Canceled {} — too late to stop {}",
                label(&stopped),
                label(&late)
            ),
        }
    }

    /// The user selected a destination in Walkthrough Review. Use the same
    /// visible session launcher as Actions without shaping the saved document.
    pub async fn send_walkthrough(
        &self,
        destination: &super::walkthrough::Destination,
        message: &str,
    ) -> Result<String, String> {
        destination.send(self.agents.as_ref(), message).await
    }

    /// Execute `action_id` from `settings` with `ctx`.
    pub async fn execute_by_id(
        &self,
        action_id: &str,
        ctx: &ActionExecutionContext,
        settings: &AppSettings,
    ) -> ActionOutcome {
        let Some(action) = find_action(settings, action_id) else {
            return self.fallback_failure(ctx, MISSING_ACTION_MESSAGE);
        };
        if !action.enabled {
            return self.fallback_failure(ctx, DISABLED_ACTION_MESSAGE);
        }
        self.execute(&action, ctx, settings).await
    }

    /// Execute a concrete `action` with consent, program-words check, dispatch, and `action.ran`.
    pub async fn execute(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        settings: &AppSettings,
    ) -> ActionOutcome {
        self.execute_delivering(action, ctx, settings, None).await
    }

    pub async fn execute_delivering(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        settings: &AppSettings,
        reply: Option<&dyn ReplySink>,
    ) -> ActionOutcome {
        self.execute_controlled(action, ctx, settings, reply, &ActionRun::default())
            .await
    }

    pub async fn execute_controlled(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        settings: &AppSettings,
        reply: Option<&dyn ReplySink>,
        run: &ActionRun,
    ) -> ActionOutcome {
        let canceled = || {
            let outcome = canceled_action();
            self.publish_action_ran(action, ctx, &outcome, None);
            outcome
        };
        if !action.enabled {
            if !run.decide(RunPhase::Delivering) {
                return canceled();
            }
            return self.fallback_failure(ctx, DISABLED_ACTION_MESSAGE);
        }

        // Program-initiated guard (`a19-confirmed-actions`).
        if !ctx.source.is_user_started() && !self.consent.allow_program_initiated() {
            return ActionOutcome {
                ok: false,
                message: "Action canceled.".to_owned(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: true,
            };
        }

        // Program-words rule (`a19-21`): words supplied or changed by a program cannot reach
        // coding agents or Claude Code channels unless `api_agent_prompts` is enabled.
        let is_program_words = ctx.program_words || !ctx.source.is_user_started();
        if is_program_words && !program_words_allowed(action, settings) {
            let outcome = ActionOutcome {
                ok: false,
                message: PROGRAM_WORDS_REFUSED_MESSAGE.to_owned(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
            self.publish_action_ran(action, ctx, &outcome, None);
            return outcome;
        }

        // Testing the Claude Code channel only counts connected sessions. Never
        // send the editor's sample or start a conversation in any of them.
        if run.trial && action.kind == ActionKind::ClaudeChannel {
            if !run.decide(RunPhase::Delivering) {
                return canceled();
            }
            let count = self.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL));
            return ActionOutcome {
                ok: count > 0,
                message: match count {
                    0 => NO_CHANNEL_LISTENER_MESSAGE.into(),
                    1 => "1 Claude Code session is listening".into(),
                    _ => format!("{count} Claude Code sessions are listening"),
                },
                stopped: false,
                ..canceled_action()
            };
        }

        // Scripts broadcast policy (`a19-confirmed-actions`).
        if action.kind == ActionKind::Scripts && !self.consent.allow_scripts_broadcast() {
            return ActionOutcome {
                ok: false,
                message: "Action canceled.".to_owned(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: true,
            };
        }

        // Bind before asking. A pairing changed while the prompt is open must
        // never receive words approved for the previous computer.
        let paired = if action.kind == ActionKind::InstalledAgent
            && action.param_str("agent") == ow_core::host_jobs::REMOTE_HOST
        {
            if *run.phase.borrow() == RunPhase::Canceled {
                return canceled();
            }
            let target = if action.param_str("mode") == "ask" {
                self.agents.paired_agent()
            } else {
                Err(HOST_ASK_ONLY.to_owned())
            };
            match target {
                Ok(target) => Some(target),
                Err(message) => {
                    if !run.decide(RunPhase::Delivering) {
                        return canceled();
                    }
                    let outcome = ActionOutcome {
                        message,
                        stopped: false,
                        ..canceled_action()
                    };
                    self.publish_action_ran(action, ctx, &outcome, None);
                    return outcome;
                }
            }
        } else {
            None
        };

        // Explicit consent check (`a19-confirmed-actions`).
        if action.kind != ActionKind::CopyOnly {
            let mut disclosure = build_action_disclosure(action, ctx);
            if let Some(host) = &paired {
                disclosure.destination = format!("{} · {}", disclosure.destination, host.computer);
            }
            let decision = tokio::select! {
                biased;
                () = run.canceled() => return canceled(),
                decision = self.consent.confirm_action_async(&disclosure) => decision,
            };
            if let ConsentDecision::Declined(reason) = decision {
                return ActionOutcome {
                    ok: false,
                    message: reason,
                    output: None,
                    output_target: ActionOutput::None,
                    copied_fallback: false,
                    stopped: true,
                };
            }
        }

        // A link or session handoff cannot be recalled once dispatched. As
        // with a POST, Cancel can still suppress late output and fallback copies.
        let interruptible = action.kind == ActionKind::RunProgram
            || (action.kind == ActionKind::InstalledAgent && action.param_str("mode") != "handoff");
        let opening = action.kind == ActionKind::OpenUrl
            || (action.kind == ActionKind::InstalledAgent && !interruptible);
        let wait_for_reply = interruptible || opening || action.kind == ActionKind::Webhook;
        if opening && !run.decide(RunPhase::Posted) {
            return canceled();
        }
        if !wait_for_reply && !run.decide(RunPhase::Delivering) {
            return canceled();
        }

        let dispatch = async {
            match action.kind {
                ActionKind::CopyOnly if !ctx.source.is_user_started() => ActionOutcome {
                    ok: true,
                    message: "Put in the Scratchpad".into(),
                    output: Some(ctx.text.clone()),
                    output_target: ActionOutput::Scratchpad,
                    copied_fallback: false,
                    stopped: false,
                },
                ActionKind::CopyOnly => self.run_copy_only(ctx),
                ActionKind::OpenUrl => self.run_open_url(action, &ctx.text),
                ActionKind::Webhook => self.run_webhook(action, ctx, run).await,
                ActionKind::RunProgram => self.run_program(action, ctx).await,
                ActionKind::InstalledAgent => {
                    let agents = paired
                        .as_ref()
                        .map_or(&self.agents, |host| &host.dispatcher);
                    Self::run_installed_agent(agents.as_ref(), action, ctx).await
                }
                ActionKind::ClaudeChannel => self.run_claude_channel(action, ctx, is_program_words),
                ActionKind::Scripts => self.run_scripts(),
            }
        };
        let mut outcome = if interruptible {
            tokio::select! {
                biased;
                () = run.canceled() => canceled_action(),
                result = dispatch => result,
            }
        } else {
            // The request may have already arrived. Keep its real status for
            // action.ran, but suppress both the response and fallback copy.
            dispatch.await
        };
        if wait_for_reply && !run.decide(RunPhase::Delivering) {
            outcome.output_target = ActionOutput::None;
            self.publish_action_ran(action, ctx, &outcome, None);
            return canceled_action();
        }

        // A Settings probe returns its answer to the editor only. In particular,
        // a failed probe must never put the sample words onto the clipboard.
        if run.trial {
            outcome.output_target = ActionOutput::None;
            self.publish_action_ran(action, ctx, &outcome, None);
            return outcome;
        }

        // Route output for Copy/Paste fallback when user-started action failed.
        if !outcome.ok
            && !outcome.stopped
            && action.kind != ActionKind::CopyOnly
            && ctx.source.is_user_started()
            && self
                .clipboard
                .copy_rich(&ctx.text, ctx.html.as_deref())
                .is_ok()
        {
            outcome.copied_fallback = true;
        }

        // Program-started jobs never touch the user's clipboard or paste into an app;
        // redirect Paste/Clipboard output targets to Scratchpad.
        if !ctx.source.is_user_started()
            && matches!(
                outcome.output_target,
                ActionOutput::Paste | ActionOutput::Clipboard
            )
        {
            outcome.output_target = ActionOutput::Scratchpad;
        }

        if let Some(sink) = reply
            && outcome.ok
            && !(action.kind == ActionKind::CopyOnly && ctx.source.is_user_started())
        {
            self.route_reply(
                &mut outcome,
                &action.name,
                ctx.source.is_user_started(),
                sink,
            );
        }
        let scripts_text = if action.kind == ActionKind::Scripts && outcome.ok {
            Some(ctx.text.clone())
        } else {
            None
        };
        self.publish_action_ran(action, ctx, &outcome, scripts_text);
        outcome
    }

    fn route_reply(
        &self,
        result: &mut ActionOutcome,
        name: &str,
        user: bool,
        sink: &dyn ReplySink,
    ) {
        let Some(text) = result
            .output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            if result.output_target != ActionOutput::None && result.message.is_empty() {
                result.message = format!("Sent to {name} — nothing came back");
            }
            result.output_target = ActionOutput::None;
            return;
        };
        let copy = || self.clipboard.copy_text(text).is_ok();
        match result.output_target {
            ActionOutput::None => {}
            ActionOutput::Scratchpad => {
                sink.scratchpad(text);
                if result.message.is_empty() {
                    result.message = format!("{name} answered in the Scratchpad");
                }
            }
            ActionOutput::Notice => {
                result.message = short_notice_text(text, 140);
                if user
                    && text
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .count()
                        > 140
                    && copy()
                {
                    result.message.push_str(" — full answer copied");
                }
            }
            ActionOutput::Clipboard | ActionOutput::Paste => {
                let reason = if result.output_target == ActionOutput::Paste {
                    match sink.paste(text) {
                        Ok(()) => {
                            result.message = format!("Pasted {name}'s answer");
                            return;
                        }
                        Err(reason) => Some(reason),
                    }
                } else {
                    None
                };
                if copy() {
                    result.output_target = ActionOutput::Clipboard;
                    result.message = reason.map_or_else(
                        || format!("Copied {name}'s answer"),
                        |why| format!("Copied — {why}"),
                    );
                } else {
                    result.ok = false;
                    result.message = format!("Couldn't copy {name}'s answer");
                    result.output_target = ActionOutput::None;
                }
            }
        }
    }

    fn fallback_failure(&self, ctx: &ActionExecutionContext, message: &str) -> ActionOutcome {
        let copied_fallback = ctx.source.is_user_started()
            && self
                .clipboard
                .copy_rich(&ctx.text, ctx.html.as_deref())
                .is_ok();
        ActionOutcome {
            ok: false,
            message: message.to_owned(),
            output: None,
            output_target: ActionOutput::None,
            copied_fallback,
            stopped: false,
        }
    }

    fn run_copy_only(&self, ctx: &ActionExecutionContext) -> ActionOutcome {
        match self.clipboard.copy_rich(&ctx.text, ctx.html.as_deref()) {
            Ok(()) => ActionOutcome {
                ok: true,
                message: "Copied".to_owned(),
                output: None,
                output_target: ActionOutput::Clipboard,
                copied_fallback: false,
                stopped: false,
            },
            Err(err) => ActionOutcome {
                ok: false,
                message: err,
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            },
        }
    }

    fn run_open_url(&self, action: &Action, text: &str) -> ActionOutcome {
        let tpl = action.param_str("template");
        let uri = match expand_link_template(&tpl, text) {
            Ok(u) => u,
            Err(err) => {
                return ActionOutcome {
                    ok: false,
                    message: err.to_string(),
                    output: None,
                    output_target: ActionOutput::None,
                    copied_fallback: false,
                    stopped: false,
                };
            }
        };
        let too_long_for_claude =
            link_scheme(&uri) == "claude" && text.chars().count() > CLAUDE_APP_TEXT_MAX;
        if too_long_for_claude || uri.chars().count() > super::catalog::LINK_MAX_CHARS {
            return ActionOutcome {
                ok: false,
                message: if too_long_for_claude {
                    format!(
                        "That's too long for the Claude app ({CLAUDE_APP_TEXT_MAX} characters at most)"
                    )
                } else {
                    "That's too long to open as a link.".to_owned()
                },
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }
        match self.links.open_url(&uri) {
            Ok(()) => ActionOutcome {
                ok: true,
                message: String::new(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            },
            Err(err) => ActionOutcome {
                ok: false,
                message: err,
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            },
        }
    }

    pub fn signing_secret(&self, id: &str, rotate: bool) -> crate::error::AutomationResult<String> {
        let key = action_secret_name(id);
        if !rotate && let Some(existing) = self.secrets.get_secret(&key)?.filter(|s| !s.is_empty())
        {
            return Ok(existing);
        }
        let fresh = new_secret();
        self.secrets.set_secret(&key, &fresh)?;
        Ok(fresh)
    }

    pub fn forget_signing_secret(&self, id: &str) -> crate::error::AutomationResult<()> {
        self.secrets.delete_secret(&action_secret_name(id))
    }

    async fn run_webhook(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        run: &ActionRun,
    ) -> ActionOutcome {
        let url = action.param_str("url");
        let secret = match self.signing_secret(&action.id, false) {
            Ok(secret) => secret,
            Err(err) => {
                return ActionOutcome {
                    ok: false,
                    message: err.to_string(),
                    output: None,
                    output_target: ActionOutput::None,
                    copied_fallback: false,
                    stopped: false,
                };
            }
        };

        let payload = ctx.webhook_payload(action);
        // Secret lookup may wait on the system credential store. A cancellation
        // during that wait still prevents the request from leaving this device.
        if !run.decide(RunPhase::Posted) {
            return canceled_action();
        }
        let (record, reply_bytes) = post_signed_reply(
            self.transport.as_ref(),
            &url,
            &payload,
            &secret,
            WEBHOOK_TIMEOUT_SECS,
            MAX_REPLY_BYTES,
            None,
            None,
        )
        .await;

        if !record.ok {
            return ActionOutcome {
                ok: false,
                message: record.error,
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }

        let extracted_reply = reply_bytes.and_then(|bytes| parse_reply_text(&bytes));
        let output_target = action.output_target();
        let message = if extracted_reply.is_none() && output_target != ActionOutput::None {
            format!("Sent to {} \u{2014} nothing came back", action.name)
        } else {
            String::new()
        };

        ActionOutcome {
            ok: true,
            message,
            output: extracted_reply,
            output_target,
            copied_fallback: false,
            stopped: false,
        }
    }

    async fn run_program(&self, action: &Action, ctx: &ActionExecutionContext) -> ActionOutcome {
        let mut extra = BTreeMap::new();
        extra.insert("OPENWHISPER_ACTION_ID".to_owned(), action.id.clone());
        extra.insert("OPENWHISPER_ACTION_NAME".to_owned(), action.name.clone());
        extra.insert(
            "OPENWHISPER_JOB_ID".to_owned(),
            ctx.job_id.as_str().to_owned(),
        );
        extra.insert(
            "OPENWHISPER_SOURCE".to_owned(),
            source_wire_name(ctx.source).to_owned(),
        );

        let spec = ProgramSpec {
            program: action.param_str("program"),
            args: action.param_str_list("args"),
            stdin: ctx.text.as_bytes().to_vec(),
            env: process_child_env(&extra),
            cwd: None,
            timeout: Duration::from_secs(u64::from(action.param_u32("timeout_s").max(1))),
        };

        let out = self.launcher.run(spec).await;
        if let Some(err) = out.error {
            return ActionOutcome {
                ok: false,
                message: err,
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }
        if out.exit_code != Some(0) {
            return ActionOutcome {
                ok: false,
                message: format!("Exited with code {}", out.exit_code.unwrap_or(-1)),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }

        let stdout_text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let output = if stdout_text.is_empty() {
            None
        } else {
            Some(stdout_text)
        };
        ActionOutcome {
            ok: true,
            message: String::new(),
            output,
            output_target: action.output_target(),
            copied_fallback: false,
            stopped: false,
        }
    }

    async fn run_installed_agent(
        agents: &dyn AgentDispatcher,
        action: &Action,
        ctx: &ActionExecutionContext,
    ) -> ActionOutcome {
        let prompt = ctx.agent_prompt(action);
        // The disclosed prompt already contains the escaped selection exactly once.
        agents.dispatch(action, &prompt, None).await
    }

    fn run_claude_channel(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        is_program_words: bool,
    ) -> ActionOutcome {
        if self.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)) == 0 {
            return ActionOutcome {
                ok: false,
                message: NO_CHANNEL_LISTENER_MESSAGE.to_owned(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }
        let origin = if is_program_words {
            "program"
        } else {
            "dictated"
        };
        self.bus.publish_app_event(AppEvent::ChannelMessage {
            job_id: ctx.job_id.clone(),
            source: ctx.source,
            origin: origin.to_owned(),
            action_id: action.id.clone(),
            text: ctx.text.clone(),
            app: ctx.app.clone(),
        });
        ActionOutcome {
            ok: true,
            message: "Sent to Claude Code".to_owned(),
            output: None,
            output_target: ActionOutput::None,
            copied_fallback: false,
            stopped: false,
        }
    }

    fn run_scripts(&self) -> ActionOutcome {
        let listeners = self.bus.subscriber_count(Some(LABEL_SSE))
            + self.bus.subscriber_count(Some(LABEL_WEBHOOKS))
            + self.bus.subscriber_count(Some(LABEL_PROGRAMS))
            + self.bus.subscriber_count(Some(LABEL_MCP_EVENTS));
        if listeners == 0 {
            return ActionOutcome {
                ok: false,
                message: NO_SCRIPTS_LISTENER_MESSAGE.to_owned(),
                output: None,
                output_target: ActionOutput::None,
                copied_fallback: false,
                stopped: false,
            };
        }
        ActionOutcome {
            ok: true,
            message: "Sent to your scripts".to_owned(),
            output: None,
            output_target: ActionOutput::None,
            copied_fallback: false,
            stopped: false,
        }
    }

    fn publish_action_ran(
        &self,
        action: &Action,
        ctx: &ActionExecutionContext,
        outcome: &ActionOutcome,
        scripts_text: Option<String>,
    ) {
        // An answer belongs to its selected destination. Subscribers only need
        // the delivery status, never the text of a notice.
        let (message, output) = if outcome.copied_fallback {
            (
                format!("{} — copied instead", outcome.message),
                ActionOutput::Clipboard,
            )
        } else if outcome.output_target == ActionOutput::Notice {
            let suffix = if outcome.message.ends_with(" — full answer copied") {
                " — full answer copied"
            } else {
                ""
            };
            (
                format!("Showed {}'s answer{suffix}", action.name),
                ActionOutput::Notice,
            )
        } else if outcome.ok && outcome.message.is_empty() {
            (format!("Sent to {}", action.name), outcome.output_target)
        } else {
            (outcome.message.clone(), outcome.output_target)
        };
        self.bus.publish_app_event(AppEvent::ActionRan {
            job_id: ctx.job_id.clone(),
            source: ctx.source,
            action_id: action.id.clone(),
            name: action.name.clone(),
            kind: action.kind.wire_name().to_owned(),
            ok: outcome.ok,
            message: message.chars().take(500).collect(),
            output: output.as_str().to_owned(),
            text: scripts_text,
        });
    }
}

/// Extract a string `"text"` field from a JSON object reply body (`services/actions/runtime.py:reply_text`).
#[must_use]
pub fn parse_reply_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let Value::Object(obj) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    obj.get("text")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Collapse whitespace and truncate a notice snippet to `limit` characters (default 140) with `"…"`.
#[must_use]
pub fn short_notice_text(text: &str, limit: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= limit || limit == 0 {
        return collapsed;
    }
    if limit == 1 {
        return "\u{2026}".to_owned();
    }
    let prefix: String = collapsed.chars().take(limit - 1).collect();
    format!("{}\u{2026}", prefix.trim_end())
}

const fn source_wire_name(source: JobSource) -> &'static str {
    match source {
        JobSource::Hotkey => "hotkey",
        JobSource::Ui => "ui",
        JobSource::Api => "api",
        JobSource::Mcp => "mcp",
        JobSource::Dbus => "dbus",
    }
}
