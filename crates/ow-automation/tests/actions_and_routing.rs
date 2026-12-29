use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::Poll;

use ow_automation::actions::{
    Action, ActionExecutionContext, ActionKind, ActionOutcome, ActionRuntime, ActionShaping,
    AgentDispatcher, AlwaysConfirmGate, FailClosedConsentGate, FakeAgentDispatcher,
    FakeClipboardSink, FakeLinkOpener, FakeVoiceRouteJudge, RoutePlan, RouteTrigger,
    RoutingFailure, ScriptedConsentGate, VoiceRouter, action_presets, action_secret_name,
    build_webhook_action_payload, expand_link_template, gate, phonetic_sound, routing_status,
    runtime::{ActionRun, PairedAgent},
    shape_agent_prompt, validate_action, words_sound_alike,
};
use ow_automation::hooks::webhooks::BoxFuture;
use ow_automation::hooks::{
    EventBus, FakeProgramLauncher, InMemorySecretStore, LABEL_CLAUDE_CHANNEL, MockHttpTransport,
    ProgramOutput, SecretStore, new_secret, verify_signature,
};
use ow_core::{AppSettings, JobId, JobSource};
use serde_json::{Value, json};

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn sample_claude_action() -> Action {
    Action {
        id: "act-claude".to_owned(),
        name: "Ask Claude".to_owned(),
        kind: ActionKind::InstalledAgent,
        params: params(&[
            ("agent", json!("claude")),
            ("mode", json!("ask")),
            ("surface", json!("code")),
            ("output", json!("show")),
            ("include_selection", json!(true)),
        ]),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec!["Claude".to_owned(), "ask Claude".to_owned()],
        description: "Ask Claude to help".to_owned(),
        enabled: true,
    }
}

fn sample_webhook_action() -> Action {
    Action {
        id: "act-hook".to_owned(),
        name: "Post Note".to_owned(),
        kind: ActionKind::Webhook,
        params: params(&[
            ("url", json!("https://example.test/note")),
            ("timeout_s", json!(5)),
            ("output", json!("show")),
        ]),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec!["post note".to_owned()],
        description: "Send note to webhook".to_owned(),
        enabled: true,
    }
}

fn sample_copy_action() -> Action {
    Action {
        id: "act-copy".to_owned(),
        name: "Copy Only".to_owned(),
        kind: ActionKind::CopyOnly,
        params: BTreeMap::new(),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec!["copy only".to_owned()],
        description: "Copy to clipboard".to_owned(),
        enabled: true,
    }
}

#[test]
fn action_catalog_validation_redaction_links_and_prompt_shaping() {
    let presets = action_presets();
    assert!(presets.len() >= 8);

    // Valid link template expands percent-encoded text.
    let expanded = expand_link_template("claude://new?q={text}", "hello & world?").expect("expand");
    assert_eq!(expanded, "claude://new?q=hello%20%26%20world%3F");

    // Refused dangerous schemes.
    assert!(expand_link_template("javascript:alert({text})", "x").is_err());
    assert!(expand_link_template("file:///etc/passwd?q={text}", "x").is_err());

    // Spoken name collision rejected across sibling actions.
    let a1 = sample_claude_action();
    let mut a2 = sample_webhook_action();
    a2.spoken_names = vec!["claude".to_owned()];
    assert!(validate_action(&a2, &[a1]).is_err());

    // PublicAction redacts sensitive params (URLs, paths, args).
    let public_hook = sample_webhook_action().public_view();
    let public_json = serde_json::to_value(&public_hook).expect("serialize");
    assert!(!public_json.to_string().contains("example.test"));

    // Context shaping wraps OpenWhisper context block cleanly.
    let shaped = shape_agent_prompt("explain this error", Some("fn main() {}"));
    assert!(shaped.contains("<context source=\"OpenWhisper\">"));
    assert!(shaped.contains("fn main() {}"));
    assert!(shaped.contains("explain this error"));

    let payload = build_webhook_action_payload(
        &sample_webhook_action(),
        "hi",
        "job-1",
        Some("hi"),
        "",
        None,
    );
    assert_eq!(payload["action"]["id"], "act-hook");
    assert_eq!(payload["text"], "hi");
    assert_eq!(payload.get("raw_text"), Some(&Value::Null));
    assert_eq!(payload["language"], "");
}

#[test]
fn voice_routing_gate_phonetics_and_plan_parsing() {
    assert_eq!(phonetic_sound("Claude"), phonetic_sound("cloud"));
    assert!(words_sound_alike("Claude", "cloud"));

    let actions = vec![sample_claude_action(), sample_webhook_action()];

    // Lead-in + phonetic match ("hey cloud, summarize this") matches Ask Claude.
    let matches = gate(
        "Hey cloud, summarize this diff",
        &actions,
        RouteTrigger::Auto,
    );
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].action_id, "act-claude");
    assert!(matches[0].leading);

    // Trailing match only activates on Hotkey, not Auto.
    assert!(
        gate(
            "summarize this diff with Claude",
            &actions,
            RouteTrigger::Auto
        )
        .is_empty()
    );
    let trailing = gate(
        "summarize this diff with Claude",
        &actions,
        RouteTrigger::Hotkey,
    );
    assert_eq!(trailing.len(), 1);
    assert_eq!(trailing[0].action_id, "act-claude");

    // Plan building produces a choice for the matched action.
    let plan = RoutePlan::build("Hey Claude, refactor this", RouteTrigger::Hotkey, &actions)
        .expect("route plan");
    assert!(plan.candidates.iter().any(|c| c == "act-claude"));
}

#[tokio::test]
async fn voice_router_respects_explicit_routing_and_consent_gate() {
    let actions = vec![sample_claude_action()];
    let mut settings = AppSettings::default();
    settings.automation.voice_routing_enabled = true;
    settings.automation.voice_routing_on_dictation = false; // explicit-routing default
    settings.automation.actions = vec![serde_json::to_value(&actions[0]).unwrap()];

    let judge = Arc::new(FakeVoiceRouteJudge::returning_action(
        "act-claude",
        0.95,
        Some("refactor this".to_owned()),
    ));
    let bus = EventBus::new(16, 0);

    // 1. Auto-routing on normal dictation is disabled by default (`a19-explicit-routing`).
    let status = routing_status(&settings, true, true);
    assert!(status.enabled);
    assert!(status.ready);
    settings.automation.voice_routing_on_dictation = true;
    assert!(!routing_status(&settings, true, false).ready);

    let router = VoiceRouter::new(
        judge.clone(),
        Arc::new(AlwaysConfirmGate {
            allow_auto_routing: false,
            ..AlwaysConfirmGate::default()
        }),
        bus.clone(),
    );
    let skipped = router
        .decide(
            &JobId::from("job-auto"),
            "Hey Claude, refactor this",
            RouteTrigger::Auto,
            &actions,
        )
        .await;
    assert!(skipped.is_none());

    // 2. Hotkey trigger + FailClosedConsentGate returns ConsentDeclined (fail-closed safety).
    let fail_closed_router =
        VoiceRouter::new(judge.clone(), Arc::new(FailClosedConsentGate), bus.clone());
    let declined = fail_closed_router
        .decide(
            &JobId::from("job-declined"),
            "Hey Claude, refactor this",
            RouteTrigger::Hotkey,
            &actions,
        )
        .await
        .expect("decision");
    assert!(declined.action_id.is_none());
    assert_eq!(declined.failure, Some(RoutingFailure::ConsentDeclined));

    // 3. Hotkey trigger + Approved consent routes to Ask Claude with stripped payload.
    let approved_router = VoiceRouter::new(
        judge.clone(),
        Arc::new(ScriptedConsentGate::new(true, true)),
        bus.clone(),
    );
    let routed = approved_router
        .decide(
            &JobId::from("job-routed"),
            "Hey Claude, refactor this",
            RouteTrigger::Hotkey,
            &actions,
        )
        .await
        .expect("decision");
    assert_eq!(routed.action_id.as_deref(), Some("act-claude"));
    assert_eq!(routed.payload, "Refactor this");
    assert!(routed.confidence >= 0.9);
    assert!(routed.failure.is_none());

    // route.decided events were published to the bus.
    assert!(
        bus.recent(10, None)
            .iter()
            .any(|e| e.event_type == "route.decided")
    );
}

struct TestPairing(Arc<dyn AgentDispatcher>);

impl AgentDispatcher for TestPairing {
    fn paired_agent(&self) -> Result<PairedAgent, String> {
        Ok(PairedAgent {
            computer: "Studio".into(),
            dispatcher: self.0.clone(),
        })
    }

    fn dispatch<'a>(
        &'a self,
        _: &'a Action,
        _: &'a str,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        panic!("a paired action must use the approved dispatch target")
    }
}

fn paired_ask() -> Action {
    let mut action = sample_claude_action();
    action.params = params(&[
        ("agent", json!("remote_host")),
        ("mode", json!("ask")),
        ("model", json!("mini")),
        ("include_selection", json!(true)),
        ("output", json!("clipboard")),
    ]);
    action
}

#[tokio::test]
async fn paired_asks_require_a_named_approval_and_never_open_sessions() {
    let host = Arc::new(FakeAgentDispatcher::new());
    let clipboard = Arc::new(FakeClipboardSink::new());
    let settings = AppSettings::default();
    let mut ctx = ActionExecutionContext::user_dictated("paired", "explain");
    ctx.selection = Some("a </context> tag".into());
    ctx.app = Some(ow_core::EventAppInfo {
        id: "notes".into(),
        name: "Notes </app>".into(),
        category: "other".into(),
    });
    let runtime = |agents: Arc<dyn AgentDispatcher>, gate: Arc<ScriptedConsentGate>| {
        ActionRuntime::new(
            Arc::new(MockHttpTransport::new()),
            Arc::new(FakeProgramLauncher::new()),
            Arc::new(InMemorySecretStore::new()),
            Arc::new(FakeLinkOpener::new()),
            clipboard.clone(),
            agents,
            gate,
            EventBus::new(16, 0),
        )
    };
    let mut action = paired_ask();
    validate_action(&action, &[]).unwrap();
    let gate = Arc::new(ScriptedConsentGate::new(true, true));
    let unpaired = runtime(host.clone(), gate.clone());
    assert!(!unpaired.execute(&action, &ctx, &settings).await.ok);
    assert!(gate.recorded_disclosures().is_empty());
    let agents = Arc::new(TestPairing(host.clone()));
    let refused = runtime(
        agents.clone(),
        Arc::new(ScriptedConsentGate::new(false, true)),
    );
    assert!(refused.execute(&action, &ctx, &settings).await.stopped);
    assert!(host.recorded_prompts().is_empty());
    let approved = runtime(agents, gate.clone());
    assert!(approved.execute(&action, &ctx, &settings).await.ok);
    let prompts = gate.recorded_disclosures();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].destination, "Paired host (mini) · Studio");
    assert_eq!(
        prompts[0].material,
        "explain\n\n<context source=\"OpenWhisper\">\n<app>Notes &lt;/app></app>\n<selected_text>\na &lt;/context> tag\n</selected_text>\n</context>"
    );
    assert_eq!(
        host.recorded_prompts(),
        [(action.id.clone(), prompts[0].material.clone())]
    );

    action.params.insert("mode".into(), json!("handoff"));
    assert!(validate_action(&action, &[]).is_err());
    let invalid_import = approved.execute(&action, &ctx, &settings).await;
    assert!(!invalid_import.ok);
    assert!(invalid_import.message.contains("Quick answer"));
    assert_eq!(host.recorded_prompts().len(), 1);
    assert_eq!(gate.recorded_disclosures().len(), 1);
    assert!(clipboard.copied_texts().is_empty());
}

struct WaitingAgent(tokio::sync::Notify);
impl AgentDispatcher for WaitingAgent {
    fn dispatch<'a>(
        &'a self,
        _: &'a Action,
        _: &'a str,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, ActionOutcome> {
        Box::pin(async move {
            self.0.notify_one();
            std::future::pending().await
        })
    }
}

#[tokio::test]
async fn cancel_drops_an_inflight_quick_answer_without_copying_or_delivering_it() {
    let agent = Arc::new(WaitingAgent(tokio::sync::Notify::new()));
    for action in [sample_claude_action(), paired_ask()] {
        let clipboard = Arc::new(FakeClipboardSink::new());
        let agents: Arc<dyn AgentDispatcher> = if action.param_str("agent") == "remote_host" {
            Arc::new(TestPairing(agent.clone()))
        } else {
            agent.clone()
        };
        let runtime = ActionRuntime::new(
            Arc::new(MockHttpTransport::new()),
            Arc::new(FakeProgramLauncher::new()),
            Arc::new(InMemorySecretStore::new()),
            Arc::new(FakeLinkOpener::new()),
            clipboard.clone(),
            agents,
            Arc::new(AlwaysConfirmGate::default()),
            EventBus::new(16, 0),
        );
        let run = ActionRun::default();
        let ctx = ActionExecutionContext::user_dictated("quick-answer", "private words");
        let settings = AppSettings::default();
        let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(
                runtime.execute_controlled(&action, &ctx, &settings, None, &run),
                async {
                    agent.0.notified().await;
                    assert!(run.cancel());
                    assert!(!run.cancel());
                }
            )
        })
        .await
        .expect("Cancel releases the waiting agent");
        assert!(outcome.stopped);
        assert!(!outcome.copied_fallback);
        assert!(outcome.output.is_none());
        assert!(clipboard.copied_texts().is_empty());

        let next = ActionRun::default();
        let delivered = runtime
            .execute_controlled(&sample_copy_action(), &ctx, &settings, None, &next)
            .await;
        assert!(delivered.ok);
        assert!(!next.cancel(), "copy has committed");
        assert_eq!(clipboard.copied_texts(), ["private words"]);
    }
}

#[tokio::test]
async fn leaving_settings_stops_only_its_trial_then_idle_cancel_stops_both_api_answers() {
    let clipboard = Arc::new(FakeClipboardSink::new());
    let bus = EventBus::new(16, 16);
    let runtime = ActionRuntime::new(
        Arc::new(MockHttpTransport::new()),
        Arc::new(FakeProgramLauncher::new()),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(FakeLinkOpener::new()),
        clipboard.clone(),
        Arc::new(WaitingAgent(tokio::sync::Notify::new())),
        Arc::new(AlwaysConfirmGate::default()),
        bus.clone(),
    );
    let action = sample_claude_action();
    let mut settings = AppSettings::default();
    settings.automation.api_agent_prompts = true;
    let mut ctx = ActionExecutionContext::user_dictated("api", "Private words");
    ctx.source = JobSource::Mcp;
    let sample = ActionExecutionContext::user_dictated("test", "Sample words");
    let early = runtime.reserve_trial(&action.name).unwrap();
    runtime.cancel_trial(early);
    assert!(runtime.begin_trial(early).is_none());
    {
        let id = runtime.reserve_trial(&action.name).unwrap();
        let trial = runtime.begin_trial(id).unwrap();
        assert!(runtime.begin_trial(id).is_none());
        let a = runtime.begin_background(&action.name).unwrap();
        let b = runtime.begin_background(&action.name).unwrap();
        let mut test =
            Box::pin(runtime.execute_controlled(&action, &sample, &settings, None, &trial.run));
        let mut one = Box::pin(runtime.execute_controlled(&action, &ctx, &settings, None, &a.run));
        let mut two = Box::pin(runtime.execute_controlled(&action, &ctx, &settings, None, &b.run));
        assert!(futures_util::poll!(&mut test).is_pending());
        assert!(futures_util::poll!(&mut one).is_pending());
        assert!(futures_util::poll!(&mut two).is_pending());
        runtime.cancel_trial(id);
        assert!(matches!(futures_util::poll!(&mut test), Poll::Ready(out) if out.stopped));
        assert!(futures_util::poll!(&mut one).is_pending());
        assert!(futures_util::poll!(&mut two).is_pending());
        assert_eq!(runtime.cancel_background(), "Canceled 2 actions");
        assert!(matches!(futures_util::poll!(&mut one), Poll::Ready(out) if out.stopped));
        assert!(matches!(futures_util::poll!(&mut two), Poll::Ready(out) if out.stopped));
    }
    assert_eq!(runtime.cancel_background(), "Nothing to cancel");
    assert!(clipboard.copied_texts().is_empty());
    let events = bus.recent(10, None);
    assert_eq!(events.len(), 3);
    assert!(
        events
            .iter()
            .all(|e| e.event_type == "action.ran" && e.data["ok"] == false)
    );
}

#[tokio::test]
async fn cancel_before_worker_start_prevents_copy_and_a_failed_trial_never_copies_samples() {
    let clipboard = Arc::new(FakeClipboardSink::new());
    let runtime = ActionRuntime::new(
        Arc::new(MockHttpTransport::new()),
        Arc::new(FakeProgramLauncher::new()),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(FakeLinkOpener::new()),
        clipboard.clone(),
        Arc::new(FakeAgentDispatcher::new()),
        Arc::new(AlwaysConfirmGate::default()),
        EventBus::new(16, 0),
    );
    let ctx = ActionExecutionContext::user_dictated("test", "Sample");
    let settings = AppSettings::default();
    let copy = sample_copy_action();
    let queued = runtime.begin_background(&copy.name).unwrap();
    assert_eq!(runtime.cancel_background(), "Canceled Copy Only");
    assert!(
        runtime
            .execute_controlled(&copy, &ctx, &settings, None, &queued.run)
            .await
            .stopped
    );
    let mut broken = sample_copy_action();
    broken.kind = ActionKind::ClaudeChannel;
    let id = runtime.reserve_trial("Test").unwrap();
    let trial = runtime.begin_trial(id).unwrap();
    let outcome = runtime
        .execute_controlled(&broken, &ctx, &settings, None, &trial.run)
        .await;
    assert!(!outcome.ok);
    assert!(!outcome.copied_fallback);
    assert!(clipboard.copied_texts().is_empty());
}

#[tokio::test]
async fn late_cancel_never_copies_private_words_after_a_failed_link_or_handoff() {
    struct CancelDuringOpen(ActionRun);
    impl ow_automation::actions::LinkOpener for CancelDuringOpen {
        fn open_url(&self, _: &str) -> Result<(), String> {
            assert!(self.0.cancel());
            Err("Couldn't open the app".into())
        }
    }
    impl AgentDispatcher for CancelDuringOpen {
        fn dispatch<'a>(
            &'a self,
            _: &'a Action,
            _: &'a str,
            _: Option<&'a str>,
        ) -> BoxFuture<'a, ActionOutcome> {
            Box::pin(async move {
                assert!(self.0.cancel());
                ActionOutcome {
                    ok: false,
                    message: "Couldn't open the terminal".into(),
                    output: None,
                    output_target: ow_automation::actions::ActionOutput::None,
                    copied_fallback: false,
                    stopped: false,
                }
            })
        }
    }
    for kind in [ActionKind::OpenUrl, ActionKind::InstalledAgent] {
        let run = ActionRun::default();
        let clipboard = Arc::new(FakeClipboardSink::new());
        let bus = EventBus::new(16, 0);
        let opener = Arc::new(CancelDuringOpen(run.clone()));
        let runtime = ActionRuntime::new(
            Arc::new(MockHttpTransport::new()),
            Arc::new(FakeProgramLauncher::new()),
            Arc::new(InMemorySecretStore::new()),
            opener.clone(),
            clipboard.clone(),
            opener,
            Arc::new(AlwaysConfirmGate::default()),
            bus.clone(),
        );
        let mut action = sample_claude_action();
        action.kind = kind;
        action.params = params(&[
            ("template", json!("https://example.test/?q={text}")),
            ("mode", json!("handoff")),
            ("agent", json!("codex")),
        ]);
        let ctx = ActionExecutionContext::user_dictated("launch", "Private words");
        let outcome = runtime
            .execute_controlled(&action, &ctx, &AppSettings::default(), None, &run)
            .await;
        assert!(outcome.stopped && !outcome.copied_fallback);
        assert!(clipboard.copied_texts().is_empty());
        let events = bus.recent(10, None);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["ok"], false);
        assert_eq!(events[0].data["output"], "none");
    }
}

#[tokio::test]
async fn cancel_after_a_post_reports_too_late_and_suppresses_the_answer() {
    let transport = Arc::new(MockHttpTransport::new());
    let clipboard = Arc::new(FakeClipboardSink::new());
    let bus = EventBus::new(16, 0);
    let runtime = Arc::new(ActionRuntime::new(
        transport.clone(),
        Arc::new(FakeProgramLauncher::new()),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(FakeLinkOpener::new()),
        clipboard.clone(),
        Arc::new(FakeAgentDispatcher::new()),
        Arc::new(AlwaysConfirmGate::default()),
        bus.clone(),
    ));
    let weak = Arc::downgrade(&runtime);
    transport.set_handler(move |_| {
        assert_eq!(
            weak.upgrade().unwrap().cancel_background(),
            "Too late to stop Post Note"
        );
        Ok(ow_automation::hooks::webhooks::HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{"text":"Private answer"}"#.to_vec(),
        })
    });
    let action = sample_webhook_action();
    let active = runtime.begin_background(&action.name).unwrap();
    let ctx = ActionExecutionContext::user_dictated("post", "Private words");
    let outcome = runtime
        .execute_controlled(&action, &ctx, &AppSettings::default(), None, &active.run)
        .await;
    assert!(outcome.stopped && outcome.output.is_none());
    assert!(clipboard.copied_texts().is_empty());
    assert_eq!(transport.captured_requests().len(), 1);
    let events = bus.recent(10, None);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["ok"], true);
    assert_eq!(events[0].data["output"], "none");
}

#[tokio::test]
async fn action_runtime_enforces_consent_executes_kinds_and_copies_fallback() {
    let transport = Arc::new(MockHttpTransport::new());
    let launcher = Arc::new(FakeProgramLauncher::new());
    let secrets = Arc::new(InMemorySecretStore::new());
    let links = Arc::new(FakeLinkOpener::new());
    let clipboard = Arc::new(FakeClipboardSink::new());
    let agents = Arc::new(FakeAgentDispatcher::new());
    let bus = EventBus::new(32, 0);

    let mut settings = AppSettings::default();
    settings.automation.api_agent_prompts = false;

    // Fail-closed consent gate allows CopyOnly but blocks Webhook.
    let fail_closed = ActionRuntime::new(
        transport.clone(),
        launcher.clone(),
        secrets.clone(),
        links.clone(),
        clipboard.clone(),
        agents.clone(),
        Arc::new(FailClosedConsentGate),
        bus.clone(),
    );

    let copy_ctx = ActionExecutionContext::user_dictated("job-copy", "copied text");
    let copy_out = fail_closed
        .execute(&sample_copy_action(), &copy_ctx, &settings)
        .await;
    assert!(copy_out.ok);
    assert_eq!(
        clipboard.copied_texts().last().map(String::as_str),
        Some("copied text")
    );

    let hook_action = sample_webhook_action();
    let blocked = fail_closed
        .execute(&hook_action, &copy_ctx, &settings)
        .await;
    assert!(!blocked.ok);
    assert!(blocked.stopped);
    assert!(!blocked.copied_fallback);

    // Approved runtime executes Webhook, InstalledAgent, RunProgram, OpenUrl, ClaudeChannel.
    let runtime = ActionRuntime::new(
        transport.clone(),
        launcher.clone(),
        secrets.clone(),
        links.clone(),
        clipboard.clone(),
        agents.clone(),
        Arc::new(AlwaysConfirmGate::default()),
        bus.clone(),
    );

    // 1. Webhook with signed POST + JSON reply parsing.
    let sec = new_secret();
    secrets
        .set_secret(&action_secret_name(&hook_action.id), &sec)
        .expect("store action secret");
    transport.push_status(200, br#"{"text":"saved!"}"#.to_vec());
    let hook_out = runtime.execute(&hook_action, &copy_ctx, &settings).await;
    assert!(hook_out.ok);
    assert_eq!(hook_out.output.as_deref(), Some("saved!"));
    let req = transport.captured_requests().pop().expect("webhook req");
    let ts: i64 = req.headers["webhook-timestamp"].parse().unwrap();
    assert!(verify_signature(
        &sec,
        &req.headers,
        &req.body,
        300,
        Some(ts)
    ));

    // 2. InstalledAgent forwards shaped prompt with selection to AgentDispatcher.
    let mut agent_ctx = ActionExecutionContext::user_dictated("job-agent", "fix borrow error");
    agent_ctx.selection = Some("let x = &mut y;".to_owned());
    agents.set_reply(Some("Use a narrower scope.".to_owned()));
    let agent_out = runtime
        .execute(&sample_claude_action(), &agent_ctx, &settings)
        .await;
    assert!(agent_out.ok);
    assert_eq!(agent_out.output.as_deref(), Some("Use a narrower scope."));
    let prompts = agents.recorded_prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].0, "act-claude");
    assert!(prompts[0].1.contains("let x = &mut y;"));
    assert!(prompts[0].1.contains("fix borrow error"));

    // 3. RunProgram with stdout reply.
    let prog_action = Action {
        id: "act-prog".to_owned(),
        name: "Run Tool".to_owned(),
        kind: ActionKind::RunProgram,
        params: params(&[
            ("program", json!("/usr/bin/echo")),
            ("args", json!([])),
            ("timeout_s", json!(5)),
            ("output", json!("show")),
        ]),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec![],
        description: String::new(),
        enabled: true,
    };
    launcher.push_output(ProgramOutput {
        exit_code: Some(0),
        stdout: b"tool stdout reply".to_vec(),
        elapsed_ms: 4,
        error: None,
    });
    let prog_out = runtime.execute(&prog_action, &copy_ctx, &settings).await;
    assert!(prog_out.ok);
    assert_eq!(prog_out.output.as_deref(), Some("tool stdout reply"));

    // 4. OpenUrl.
    let link_action = Action {
        id: "act-link".to_owned(),
        name: "Open Search".to_owned(),
        kind: ActionKind::OpenUrl,
        params: params(&[("template", json!("https://example.test/search?q={text}"))]),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec![],
        description: String::new(),
        enabled: true,
    };
    let link_out = runtime.execute(&link_action, &copy_ctx, &settings).await;
    assert!(link_out.ok);
    assert_eq!(
        links.opened_urls().last().map(String::as_str),
        Some("https://example.test/search?q=copied%20text")
    );

    // 5. ClaudeChannel requires a connected claude-channel SSE listener, and program_words rule
    //    blocks program-supplied words unless api_agent_prompts is enabled.
    let channel_action = Action {
        id: "act-chan".to_owned(),
        name: "Claude Channel".to_owned(),
        kind: ActionKind::ClaudeChannel,
        params: BTreeMap::new(),
        hotkey: String::new(),
        shaping: ActionShaping::Raw,
        spoken_names: vec![],
        description: String::new(),
        enabled: true,
    };
    let no_listener = runtime.execute(&channel_action, &copy_ctx, &settings).await;
    assert!(!no_listener.ok);
    // User-started failure falls back to clipboard so dictation is never lost.
    assert!(no_listener.copied_fallback);

    // Attach claude-channel subscriber -> dictation succeeds.
    let _chan_sub = bus.subscribe(None, LABEL_CLAUDE_CHANNEL);
    let trial = fail_closed
        .begin_trial(fail_closed.reserve_trial("Check").unwrap())
        .unwrap();
    let probe = fail_closed
        .execute_controlled(&channel_action, &copy_ctx, &settings, None, &trial.run)
        .await;
    assert!(probe.ok);
    assert_eq!(probe.message, "1 Claude Code session is listening");
    assert!(
        bus.recent(20, None)
            .iter()
            .all(|e| e.event_type != "channel.message")
    );
    let chan_ok = runtime.execute(&channel_action, &copy_ctx, &settings).await;
    assert!(chan_ok.ok);
    assert!(
        bus.recent(20, None)
            .iter()
            .any(|e| e.event_type == "channel.message" && e.data["origin"] == "dictated")
    );

    // Program-supplied call to ClaudeChannel is refused when api_agent_prompts == false.
    let api_ctx = ActionExecutionContext {
        job_id: JobId::from("job-api-1"),
        source: JobSource::Api,
        text: "program injected text".to_owned(),
        raw_text: None,
        language: String::new(),
        html: None,
        selection: None,
        app: None,
        program_words: true,
    };
    let refused_program = runtime.execute(&channel_action, &api_ctx, &settings).await;
    assert!(!refused_program.ok);

    // Once api_agent_prompts == true, program-supplied call succeeds with origin="program".
    settings.automation.api_agent_prompts = true;
    let allowed_program = runtime.execute(&channel_action, &api_ctx, &settings).await;
    assert!(allowed_program.ok);
    assert!(
        bus.recent(20, None)
            .iter()
            .any(|e| e.event_type == "channel.message" && e.data["origin"] == "program")
    );
}

#[test]
fn editor_preserves_private_extensions_other_rows_and_simultaneous_changes() {
    use ow_automation::actions::desktop::{ActionEdit, ActionLibrary, desktop_actions};
    let mut settings = AppSettings::default();
    let next_version = json!({"kind":"new-kind","params":{"extra":1}});
    settings.automation.actions = vec![
        json!({
            "id":"a", "name":"Notes", "kind":"program", "spoken_names":["note","take notes"],
            "params":{"program":"C:/Tools/notes.exe","args":["--saved"],"timeout_s":30,"future_key":"x"},
            "future_setting":true
        }),
        next_version.clone(),
    ];
    let library = ActionLibrary::new(&desktop_actions(&settings, vec![]));
    let python: Value =
        serde_json::from_str(include_str!("../../../ui/src/lib/actionPresets.json")).unwrap();
    assert_eq!(serde_json::to_value(&library.presets).unwrap(), python);
    let before = library.actions[0].clone();
    assert!(!before.params.contains_key("future_key"));
    let mut draft = before.clone();
    draft
        .params
        .insert("args".into(), json!(["--updated", "two words"]));
    settings.automation.actions[0]["enabled"] = json!(false);
    settings.automation.actions[0]["params"]["timeout_s"] = json!(45);
    let edit = ActionEdit {
        baseline: Some(before),
        draft,
    };
    let result = edit.clone().save(&mut settings, &[]).unwrap();
    assert!(!result.enabled);
    assert_eq!(result.spoken_names, ["note", "take notes"]);
    assert_eq!(result.param_u32("timeout_s"), 45);
    assert_eq!(result.param_str_list("args"), ["--updated", "two words"]);
    assert_eq!(settings.automation.actions[0]["future_setting"], true);
    assert_eq!(settings.automation.actions[0]["params"]["future_key"], "x");
    assert_eq!(settings.automation.actions[1], next_version);
    settings.automation.actions.remove(0);
    assert!(edit.save(&mut settings, &[]).is_err());
}

#[tokio::test]
async fn webhook_discloses_exact_payload_and_reports_only_the_actual_reply_destination() {
    use ow_automation::actions::{ActionOutput, runtime::ReplySink};
    struct Sink;
    impl ReplySink for Sink {
        fn scratchpad(&self, _: &str) {
            panic!("no answer requested in Scratchpad");
        }
        fn paste(&self, _: &str) -> Result<(), &'static str> {
            panic!("no paste requested");
        }
    }
    let transport = Arc::new(MockHttpTransport::new());
    let clipboard = Arc::new(FakeClipboardSink::new());
    let gate = Arc::new(ScriptedConsentGate::new(true, true));
    let bus = EventBus::new(16, 0);
    let runtime = ActionRuntime::new(
        transport.clone(),
        Arc::new(FakeProgramLauncher::new()),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(FakeLinkOpener::new()),
        clipboard.clone(),
        Arc::new(FakeAgentDispatcher::new()),
        gate.clone(),
        bus.clone(),
    );
    let mut action = sample_webhook_action();
    action.params.insert("output".into(), json!("notice"));
    let mut ctx = ActionExecutionContext::user_dictated("light", "Licht an");
    ctx.language = "de".into();
    ctx.raw_text = Some("licht an".into());
    ctx.html = Some("<b>local only</b>".into());
    ctx.selection = Some("private selection".into());
    ctx.app = Some(ow_core::EventAppInfo {
        id: "outlook.exe".into(),
        name: "Outlook".into(),
        category: "email".into(),
    });
    let settings = AppSettings::default();
    let answer = "private reply ".repeat(14);
    transport.push_status(200, json!({"text": answer}).to_string().into_bytes());
    let out = runtime
        .execute_delivering(&action, &ctx, &settings, Some(&Sink))
        .await;
    assert!(out.message.starts_with("private reply"));
    assert!(out.message.ends_with("full answer copied"));
    assert_eq!(clipboard.copied_texts(), [answer.trim()]);
    assert_eq!(out.output_target, ActionOutput::Notice);
    let payload: Value = serde_json::from_slice(&transport.captured_requests()[0].body).unwrap();
    assert_eq!(
        payload,
        json!({
            "v":1,"action":{"id":"act-hook","name":"Post Note"},"text":"Licht an",
            "job_id":"light","raw_text":"licht an","language":"de",
            "app":{"id":"outlook.exe","name":"Outlook","category":"email"}
        })
    );
    assert_eq!(
        serde_json::from_str::<Value>(&gate.recorded_disclosures()[0].material).unwrap(),
        payload
    );
    let events = bus.recent(8, None);
    assert_eq!(
        events[0].data["message"],
        "Showed Post Note's answer — full answer copied"
    );
    assert_eq!(events[0].data["output"], "notice");
    assert!(!events[0].data.to_string().contains("private"));

    transport.push_status(200, br#"{"text":"  "}"#.to_vec());
    let out = runtime
        .execute_delivering(&action, &ctx, &settings, Some(&Sink))
        .await;
    assert_eq!(out.output_target, ActionOutput::None);
    assert!(out.message.contains("nothing came back"));
    transport.push_status(500, vec![]);
    let out = runtime
        .execute_delivering(&action, &ctx, &settings, Some(&Sink))
        .await;
    assert!(out.copied_fallback);
    assert_eq!(clipboard.copied_texts(), [answer.trim(), "Licht an"]);
    let events = bus.recent(8, None);
    assert_eq!(events[1].data["output"], "none");
    assert_eq!(events[2].data["output"], "clipboard");
    assert_eq!(events[2].data["ok"], false);
    assert_eq!(events[2].data["message"], "HTTP 500 — copied instead");
}

#[tokio::test]
async fn desktop_replies_use_the_requested_destination_with_focus_and_program_guards() {
    use ow_automation::actions::{ActionOutput, runtime::ReplySink};
    use std::sync::Mutex;
    #[derive(Default)]
    struct Sink(Mutex<Vec<String>>);
    impl ReplySink for Sink {
        fn scratchpad(&self, answer: &str) {
            self.0.lock().unwrap().push(answer.into());
        }
        fn paste(&self, _: &str) -> Result<(), &'static str> {
            Err("the app changed")
        }
    }
    let sink = Sink::default();
    let clipboard = Arc::new(FakeClipboardSink::new());
    let agents = Arc::new(FakeAgentDispatcher::new());
    agents.set_reply(Some("Reply".into()));
    let runtime = ActionRuntime::new(
        Arc::new(MockHttpTransport::new()),
        Arc::new(FakeProgramLauncher::new()),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(FakeLinkOpener::new()),
        clipboard.clone(),
        agents.clone(),
        Arc::new(AlwaysConfirmGate::default()),
        EventBus::new(16, 0),
    );
    let settings = AppSettings::default();
    let mut ctx = ActionExecutionContext::user_dictated("reply", "question");
    ctx.selection = Some("selection".into());
    let mut action = sample_claude_action();
    action.params.insert("output".into(), json!("paste"));
    let result = runtime
        .execute_delivering(&action, &ctx, &settings, Some(&sink))
        .await;
    assert_eq!(result.output_target, ActionOutput::Clipboard);
    assert_eq!(clipboard.copied_texts(), ["Reply"]);
    assert_eq!(
        agents.recorded_prompts()[0].1.matches("selection").count(),
        1
    );
    action.params.insert("output".into(), json!("scratchpad"));
    runtime
        .execute_delivering(&action, &ctx, &settings, Some(&sink))
        .await;
    ctx.source = JobSource::Mcp;
    runtime
        .execute_delivering(&sample_copy_action(), &ctx, &settings, Some(&sink))
        .await;
    assert_eq!(*sink.0.lock().unwrap(), ["Reply", "question"]);
    assert_eq!(clipboard.copied_texts(), ["Reply"]);
    let original = runtime.signing_secret("abc", false).unwrap();
    assert_eq!(runtime.signing_secret("abc", false).unwrap(), original);
    assert_ne!(runtime.signing_secret("abc", true).unwrap(), original);
    runtime.forget_signing_secret("abc").unwrap();
}

#[test]
fn windows_terminal_prefers_a_native_install_over_a_path_shim() {
    use ow_automation::actions::agents::terminal_candidates;
    let shim = std::path::PathBuf::from("npm/codex.cmd");
    let native = std::path::PathBuf::from("native/codex.exe");
    assert_eq!(
        terminal_candidates(vec![shim.clone(), native.clone()]),
        [vec![native], vec![shim]]
    );
}

#[test]
fn agent_handoff_uses_one_surface_and_preserves_prompt_boundaries() {
    use ow_automation::actions::agents::handoff;
    let dir = tempfile::tempdir().unwrap();
    let mut action = sample_claude_action();
    action.params = params(&[
        ("agent", json!("codex")),
        ("mode", json!("handoff")),
        ("surface", json!("auto")),
        ("new_folder", json!(true)),
    ]);
    let opened = handoff(
        &action,
        "--test a & b",
        dir.path(),
        |_| Some(true),
        |uri| {
            assert!(uri.starts_with("codex://new?prompt=--test%20a%20%26%20b&path="));
            Ok(())
        },
        |_, _, _| panic!("already opened"),
    )
    .unwrap();
    assert_eq!(opened, "Opened Codex");
    let opened = handoff(
        &action,
        "--test a & b",
        dir.path(),
        |_| Some(true),
        |_| Err(ow_core::error::LinkOpenError::Failed("No handler".into())),
        |agent, args, folder| {
            assert_eq!(agent, "codex");
            assert_eq!(args, ["--", "--test a & b"]);
            assert!(
                folder.is_dir() && folder.starts_with(dir.path().join("OpenWhisper Agent Tasks"))
            );
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(opened, "Opened Codex in a terminal");
    for prompt in ["", "bad\0text"] {
        assert!(
            handoff(
                &action,
                prompt,
                dir.path(),
                |_| panic!(),
                |_| panic!(),
                |_, _, _| panic!()
            )
            .is_err()
        );
    }
    assert_eq!(
        std::fs::read_dir(dir.path().join("OpenWhisper Agent Tasks"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn explicit_agent_app_tries_cli_link_but_never_opens_terminal() {
    use ow_automation::actions::agents::handoff;
    let dir = tempfile::tempdir().unwrap();
    let mut action = sample_claude_action();
    action.params = params(&[
        ("agent", json!("claude_code")),
        ("mode", json!("handoff")),
        ("surface", json!("app")),
        ("folder", json!(dir.path())),
    ]);
    let calls = std::cell::RefCell::new(Vec::new());
    handoff(
        &action,
        "hello",
        dir.path(),
        |_| None,
        |uri| {
            calls.borrow_mut().push(uri.to_owned());
            if uri.starts_with("claude-cli:") {
                Ok(())
            } else {
                Err(ow_core::error::LinkOpenError::Failed("No desktop".into()))
            }
        },
        |_, _, _| panic!("explicit app"),
    )
    .unwrap();
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0]
            .strip_prefix("claude://code/new?q=hello&folder=")
            .unwrap(),
        calls[1]
            .strip_prefix("claude-cli://open?q=hello&cwd=")
            .unwrap()
    );
    let error = handoff(
        &action,
        "hello",
        dir.path(),
        |_| Some(true),
        |_| Err(ow_core::error::LinkOpenError::Failed("No handler".into())),
        |_, _, _| panic!("explicit app"),
    )
    .unwrap_err();
    assert_eq!(error, "No handler");
}

#[test]
fn auto_needs_a_known_handler_and_no_answer_never_starts_a_second_session() {
    use ow_automation::actions::agents::handoff;
    use ow_core::error::LinkOpenError;
    let dir = tempfile::tempdir().unwrap();
    let mut action = sample_claude_action();
    action.params = params(&[
        ("agent", json!("claude_code")),
        ("mode", json!("handoff")),
        ("surface", json!("auto")),
    ]);
    handoff(
        &action,
        "hello",
        dir.path(),
        |scheme| (scheme == "claude").then_some(false),
        |_| panic!("Auto skips missing and unknown handlers"),
        |_, _, _| Ok(()),
    )
    .unwrap();
    for surface in ["auto", "app"] {
        action.params.insert("surface".into(), json!(surface));
        let error = handoff(
            &action,
            "hello",
            dir.path(),
            |scheme| {
                assert_eq!(scheme, "claude", "never try another link after a timeout");
                Some(true)
            },
            |_| Err(LinkOpenError::NoAnswer("No answer".into())),
            |_, _, _| panic!("the first link may still open"),
        )
        .unwrap_err();
        assert_eq!(error, "No answer");
    }
    let error = handoff(
        &action,
        "hello",
        dir.path(),
        |_| Some(false),
        |_| panic!("App skips missing handlers"),
        |_, _, _| panic!("explicit App"),
    )
    .unwrap_err();
    assert!(error.contains("Install the Claude app"));
}
