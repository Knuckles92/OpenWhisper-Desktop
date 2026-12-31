use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ow_ai::agents::{
    AcpIncoming, AcpRequest, AgentDiscovery, AgentScopeDecision, CleanupOrigin, FakeAgentRunner,
    FakeProcessProbe, InstalledAgent, InstalledAgentRunner, PassOutcome, ProbeOutput,
    acp_client_capabilities, acp_client_info, acp_model_choices, acp_refusal_response,
    apply_cleanup_runner, build_claude_headless_argv, build_codex_headless_argv,
    claude_sign_in_from, cleanup_agent_authorized, codex_sign_in_from, describe_choice,
    evaluate_agent_cleanup_scope, parse_acp_line, parse_version, tool_contract,
};
use ow_ai::command::{
    BatchCleanupItem, BatchCleanupRequest, CleanupStage, CleanupStageInput, CommandPipeline,
    FakeCaretContextPort, FakeClipboardSelectionPort, KEYS_HELD_MESSAGE, PASSWORD_FIELD_MESSAGE,
    SelectionValue, batch_source_name, format_batch_transcript, looks_like_copied_line,
    read_selection, run_batch_cleanup,
};
use ow_ai::error::{AiError, CancelToken};
use ow_ai::judge::{
    FakeJudge, FastJudge, FollowingJudge, LocalJudgePurpose, REVIEW_NEEDS_LOCAL_JUDGE,
    TextModelJudge, TypeSafeJudge, VOICE_NEEDS_LOCAL_JUDGE, choice_confidence, extract_json_object,
    fit_context, openrouter_route, require_local_judge, route_from_settings, text_model_route,
    typesafe_route, validate_answers,
};
use ow_ai::llm::client::{MockHttpTransport, MockLlmClient, TranscriptCleanupClient};
use ow_ai::llm::profiles::{builtin_profile, get_profile};
use ow_ai::text::app_styles::{FocusIdentity, FocusSnapshot};
use ow_core::{BatchRelation, JobSource, ReasoningEffort, TypeSafeTextModel};
use serde_json::json;

/// Load a fixture the way the app loads its settings file.
fn settings_from(saved: serde_json::Value) -> ow_core::AppSettings {
    ow_core::AppSettings::from_json_str(&saved.to_string()).expect("settings fixture")
}

#[tokio::test]
async fn paired_questions_prefer_a_usable_local_agent_and_never_relay() {
    use ow_ai::agents::{default_question_agent, question_candidates};
    let runner = FakeAgentRunner::new();
    assert_eq!(default_question_agent(&runner, "remote_host").await, None);
    assert_eq!(
        question_candidates("codex")
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        ["codex", "claude_code", "opencode_cli"]
    );
    for id in ["claude_code", "codex", "opencode_cli"] {
        runner.register_agent(InstalledAgent {
            id: id.into(),
            path: PathBuf::from(id),
            version: "1.0".into(),
            account: String::new(),
            signed_in: Some(id != "opencode_cli"),
            problem: String::new(),
        });
    }
    assert_eq!(
        default_question_agent(&runner, "codex").await,
        Some("codex")
    );
    assert_eq!(
        default_question_agent(&runner, "remote_host").await,
        Some("claude_code")
    );
    assert_eq!(
        default_question_agent(&runner, "opencode_cli").await,
        Some("claude_code")
    );
}

#[tokio::test]
async fn quick_answers_cancel_delegated_work_on_drop_and_timeout() {
    use ow_ai::agents::{AgentModel, PassRequest, quick_answer};
    #[derive(Default)]
    struct Waiting(std::sync::Mutex<Option<PassRequest>>);
    #[async_trait::async_trait]
    impl InstalledAgentRunner for Waiting {
        async fn probe(&self, _: &str) -> Option<InstalledAgent> {
            None
        }
        async fn list_models(&self, _: &str) -> Vec<AgentModel> {
            vec![]
        }
        async fn run_pass(&self, request: PassRequest) -> PassOutcome {
            *self.0.lock().unwrap() = Some(request);
            std::future::pending().await
        }
    }
    let runner = Waiting::default();
    let ask = |timeout| {
        quick_answer(
            &runner,
            "codex",
            "private words".into(),
            "provider/model-1".into(),
            timeout,
        )
    };
    let mut pending = Box::pin(ask(Duration::from_secs(120)));
    tokio::select! {
        biased;
        _ = &mut pending => panic!("the question should wait"),
        () = std::future::ready(()) => {}
    }
    let request = runner.0.lock().unwrap().take().unwrap();
    assert_eq!(request.model, "provider/model-1");
    assert_eq!(request.user_prompt, "private words");
    assert_eq!(request.timeout_s, 120.0);
    assert!(request.tools.is_empty());
    assert!(request.system_prompt.contains("can't use tools or files"));
    assert!(!request.cancel.is_cancelled());
    drop(pending);
    assert!(request.cancel.is_cancelled());
    let timed_out = ask(Duration::from_millis(10)).await;
    assert!(!timed_out.ok && !timed_out.canceled);
    assert!(timed_out.error.contains("didn't answer in time"));
    assert!(
        runner
            .0
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .cancel
            .is_cancelled()
    );
}

#[tokio::test]
async fn quick_answers_validate_questions_and_discard_stopped_text() {
    use ow_ai::agents::quick_answer;
    let runner = FakeAgentRunner::new();
    let timeout = Duration::from_secs(120);
    for (agent, text, model) in [
        ("remote_host", "ask", ""),
        ("codex", " ", ""),
        ("codex", "ask", "unusable model"),
    ] {
        let out = quick_answer(&runner, agent, text.into(), model.into(), timeout).await;
        assert!(!out.ok);
    }
    assert!(runner.recorded_requests().is_empty());
    runner.push_outcome(PassOutcome {
        ok: true,
        canceled: true,
        text: "late reply".into(),
        error: "Canceled".into(),
        usage: json!({}),
    });
    let out = quick_answer(&runner, "codex", "ask".into(), String::new(), timeout).await;
    assert!(!out.ok && out.canceled && out.text.is_empty());
}

#[tokio::test]
async fn text_judge_retries_only_a_rejected_schema_on_the_same_budget() {
    let llm = Arc::new(MockLlmClient::new());
    let route = text_model_route(&settings_from(json!({
        "meeting_llm_provider": "ollama",
        "meeting_llm_model": "legacy-format-fixture"
    })));
    let judge = TextModelJudge::new(llm.clone(), route, "").unwrap();
    let error = |code| ow_ai::error::AiError::Stream {
        message: "Request rejected".into(),
        status: Some(code),
        transient: false,
        retry_after_s: None,
        output_seen: false,
        provider_message: "Unsupported response_format".into(),
    };
    let cancel = CancelToken::new();
    let state = json!({"text":"yes"});
    let ask = || judge.noul(&state, "Is the text yes?", None, Some(2.0), &cancel);
    llm.push_completion(Err(error(401)));
    assert_eq!(ask().await, None);
    llm.push_completion(Err(error(422)));
    llm.push_text_reply(r#"{"q":0.9}"#);
    assert_eq!(ask().await, Some(0.9));
    llm.push_text_reply(r#"{"q":0.8}"#);
    assert_eq!(ask().await, Some(0.8));
    let requests = llm.recorded_requests();
    assert_eq!(requests.len(), 4);
    for r in &requests[..2] {
        assert_eq!(r.reasoning_level.as_deref(), Some("off"));
        assert_eq!(r.options["response_format"]["json_schema"]["strict"], true);
    }
    for r in &requests[2..] {
        assert!(r.options.get("response_format").is_none());
        assert!(r.options["timeout"].as_f64().unwrap() <= 2.);
    }
    assert!(
        judge
            .noul(
                &json!({"text":"x".repeat(24_000)}),
                "Is it yes?",
                None,
                None,
                &cancel
            )
            .await
            .is_none()
    );
    assert_eq!(llm.recorded_requests().len(), 4);
}

#[tokio::test]
async fn fast_judge_probe_uses_the_selected_profile_and_validates_answers_even_when_off() {
    use ow_ai::judge::{judge_options, verify_route};
    let transport = Arc::new(MockHttpTransport::new());
    let mut settings = settings_from(json!({
        "typesafe_enabled": false,
        "typesafe_provider": "text_model",
        "typesafe_text_model": "cleanup",
        "meeting_llm_provider": "ollama",
        "meeting_llm_model": "meeting-model",
        "transcript_cleanup_provider": "ollama",
        "transcript_cleanup_model": "cleanup-model"
    }));
    let options = judge_options(settings.clone());
    assert_eq!(options.selected, options.cleanup);
    assert!(options.selected.local);
    assert_eq!(options.meeting.model, "meeting-model");
    assert_eq!(options.cleanup.model, "cleanup-model");
    let llm = Arc::new(MockLlmClient::new());
    for (source, answer, valid) in [
        (TypeSafeTextModel::Cleanup, r#"{"q":0.95}"#, true),
        (TypeSafeTextModel::Meeting, "ok", false),
    ] {
        settings.meetings.typesafe_text_model = source;
        let route = route_from_settings(&settings);
        llm.push_text_reply(answer);
        let result = verify_route(&route, transport.clone(), Some(llm.clone()), None, None).await;
        assert_eq!(result.ok, valid, "{}", result.message);
        let requests = llm.recorded_requests();
        assert_eq!(
            requests.last().unwrap().model,
            format!("{source:?}-model").to_lowercase()
        );
    }
    assert!(transport.recorded_requests().is_empty());
    for (status, valid) in [(401, false), (200, true)] {
        transport.push_json(status, json!({"answers": {"ping": 0.99}}));
        let result = verify_route(
            &typesafe_route(),
            transport.clone(),
            None,
            None,
            Some("fake".into()),
        )
        .await;
        assert_eq!(result.ok, valid, "{}", result.message);
    }
    for request in transport.recorded_requests() {
        assert_eq!(request.url, typesafe_route().endpoint);
        let body: serde_json::Value = serde_json::from_str(&request.body.unwrap()).unwrap();
        assert_eq!(body["state"], json!({"text":"yes"}));
    }
}

#[tokio::test]
async fn moving_cleanup_alone_keeps_fast_judgments_on_the_saved_local_model() {
    use ow_core::host_jobs::HostJob;

    let original: ow_core::AppSettings = serde_json::from_value(json!({
        "transcript_cleanup_provider": "ollama",
        "transcript_cleanup_model": "qwen3:8b",
        "transcript_cleanup_enabled": true,
        "typesafe_enabled": true,
        "typesafe_provider": "text_model",
        "typesafe_text_model": "cleanup"
    }))
    .unwrap();
    let moved = HostJob::TextCleanup
        .sent_to_host(&original, &json!({"text_cleanup":true}))
        .unwrap();
    assert!(HostJob::TextCleanup.on_host(&moved));
    assert!(HostJob::FastJudgments.runs_here(&moved));
    let settings = moved;
    let route = route_from_settings(&settings);
    assert_eq!(route, route_from_settings(&original));
    assert_eq!(route.id, "text_model:ollama");
    assert!(!route.uses_paired_host());
    let llm = Arc::new(MockLlmClient::new());
    llm.push_text_reply(r#"{"q":0.91}"#);
    let judge = ow_ai::judge::judge_from_settings(
        &settings,
        Arc::new(MockHttpTransport::new()),
        Some(llm.clone()),
        &|_| panic!("no cloud credential required"),
    )
    .unwrap();
    assert!(judge.is_local());
    assert_eq!(judge.model(), "qwen3:8b");
    let answer = judge
        .noul(
            &json!("local words"),
            "Is it?",
            None,
            None,
            &CancelToken::new(),
        )
        .await;
    assert_eq!(answer, Some(0.91));
    assert_eq!(llm.recorded_requests().len(), 1);
}

#[test]
fn text_model_judgments_cannot_be_forwarded_via_a_paired_provider() {
    let llm = Arc::new(MockLlmClient::new());
    for (source, previous, model) in [
        ("cleanup", None, "model"),
        ("cleanup", Some("unknown"), "model"),
        ("cleanup", Some("openrouter"), "model"),
        ("cleanup", Some("ollama"), ""),
        ("meeting", None, "model"),
    ] {
        let settings = settings_from(json!({
            "typesafe_enabled": true, "typesafe_provider": "text_model",
            "typesafe_text_model": source, "transcript_cleanup_provider": "remote_host",
            "transcript_cleanup_model": model, "meeting_llm_provider": "remote_host",
            "meeting_llm_model": model,
            "remote_route_previous": {"text_cleanup": {"transcript_cleanup_provider": previous}}
        }));
        let route = route_from_settings(&settings);
        assert!(route.uses_paired_host());
        assert!(!route.is_local());
        assert!(TextModelJudge::new(llm.clone(), route, "").is_err());
        assert!(
            ow_ai::judge::judge_from_settings(
                &settings,
                Arc::new(MockHttpTransport::new()),
                Some(llm.clone()),
                &|_| panic!("must not fall back to another provider"),
            )
            .is_none()
        );
    }
    assert!(llm.recorded_requests().is_empty());
}

#[tokio::test]
async fn fast_judge_typesafe_text_model_and_local_meeting_privacy_enforcement() {
    // 1. TypeSafeJudge (cloud) answers noul + choice and reports is_local() == false
    let transport = Arc::new(MockHttpTransport::new());
    let ts_route = typesafe_route();
    assert!(!ts_route.is_local());
    assert!(!openrouter_route().is_local());
    assert_eq!(ts_route.key_phrase(), "a TypeSafe API key");
    assert_eq!(openrouter_route().key_phrase(), "an OpenRouter API key");

    let ts_judge: Arc<dyn FastJudge> =
        Arc::new(TypeSafeJudge::new(transport.clone(), ts_route.clone(), "ts-key").unwrap());
    assert!(!ts_judge.is_local());

    // Meeting privacy rejects cloud TypeSafeJudge (`a29-local-meeting-judgments`)
    let voice_err = require_local_judge(Some(ts_judge.clone()), LocalJudgePurpose::VoiceCommands)
        .err()
        .expect("cloud judge rejected");
    assert_eq!(voice_err.to_string(), VOICE_NEEDS_LOCAL_JUDGE);
    let review_err = require_local_judge(Some(ts_judge.clone()), LocalJudgePurpose::InsightReview)
        .err()
        .expect("cloud judge rejected");
    assert_eq!(review_err.to_string(), REVIEW_NEEDS_LOCAL_JUDGE);

    // TypeSafe noul + choice
    transport.push_json(
        200,
        json!({
            "answers": { "q": 0.91 },
            "usage": { "input_tokens": 42 }
        }),
    );
    let p = ts_judge
        .noul(
            &json!({"text": "hello"}),
            "Is it a greeting?",
            None,
            None,
            &CancelToken::new(),
        )
        .await;
    assert_eq!(p, Some(0.91));

    // Boolean noul is rejected by validate_answers
    assert!(
        validate_answers(
            &json!({"answers": {"q": true}}),
            &json!({"q": {"type": "noul", "instructions": "yes?"}})
        )
        .is_err()
    );

    // Key verification over mock transport
    transport.push_json(200, json!({"answers": {"ping": 0.99}}));
    let v_ok =
        TypeSafeJudge::verify_key(transport.clone(), &ts_route, "ts-key", &CancelToken::new())
            .await;
    assert!(v_ok.ok);

    // 2. Local Ollama TextModelJudge passes require_local_judge
    let settings = settings_from(json!({
        "typesafe_provider": "text_model",
        "typesafe_text_model": "meeting",
        "meeting_llm_provider": "ollama",
        "meeting_llm_model": "qwen3:8b"
    }));
    let local_route = route_from_settings(&settings);
    assert!(local_route.is_local());

    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_text_reply(
        "<think>considering</think>{\"q\":{\"choice\":\"2\",\"probability\":0.8}}",
    );
    let local_judge: Arc<dyn FastJudge> =
        Arc::new(TextModelJudge::new(mock_llm, local_route, "").unwrap());
    assert!(local_judge.is_local());
    assert!(
        require_local_judge(Some(local_judge.clone()), LocalJudgePurpose::VoiceCommands).is_ok()
    );

    let choice = local_judge
        .choice(
            &json!({"text": "mark decision"}),
            "Pick intent",
            &json!({"none": "nothing", "decision": "mark a decision"}),
            None,
            &CancelToken::new(),
        )
        .await
        .expect("choice answer");
    // BTreeMap sorts criteria keys alphabetically: 1 -> "decision", 2 -> "none", or vice versa:
    // Let's verify confidence formula (0.8 - 0.5) / 0.5 = 0.6
    assert!((choice.confidence - choice_confidence(0.8, 2)).abs() < 1e-6);
    assert!(extract_json_object("<think>abc</think>{\"a\":1}").is_ok());

    // Context window guard rejects oversized prompts
    let mut small_ollama = get_profile(Some("ollama"), &settings).unwrap();
    small_ollama.model_metadata = Some(json!({"context_window": 1024, "max_output_tokens": 256}));
    assert!(matches!(
        fit_context(&small_ollama, "tiny", 10_000, 100),
        Err(AiError::ContextTooSmall { .. })
    ));

    // FollowingJudge tracks route changes dynamically
    let fake_local = Arc::new(FakeJudge::new("local-jev", true));
    fake_local.push_answer(Some(json!({"q": 0.77})));
    let following = FollowingJudge::new({
        let j = fake_local.clone();
        Arc::new(move || Some(j.clone() as Arc<dyn FastJudge>))
    });
    assert!(following.is_local());
    assert_eq!(following.model(), "local-jev");
    assert_eq!(
        following
            .noul(&json!({}), "ok?", None, None, &CancelToken::new())
            .await,
        Some(0.77)
    );
    let _ = text_model_route(&settings);
}

#[tokio::test]
async fn discovery_checks_version_and_sign_in_with_independent_deadlines() {
    use ow_ai::agents::ProcessProbe;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Probe {
        version: &'static str,
        sign_in: Option<&'static str>,
        checked: AtomicBool,
    }

    #[async_trait::async_trait]
    impl ProcessProbe for Probe {
        async fn run(
            &self,
            _: &std::path::Path,
            args: &[String],
            timeout: Duration,
        ) -> ProbeOutput {
            let stdout = if args == ["--version"] {
                assert_eq!(timeout, Duration::from_secs(6));
                self.version
            } else {
                let command = self.sign_in.expect("unexpected sign-in probe");
                assert_eq!(args, [command, "status"]);
                assert_eq!(timeout, Duration::from_secs(10));
                assert!(!self.checked.swap(true, Ordering::SeqCst));
                if command == "auth" {
                    r#"{"loggedIn": true}"#
                } else {
                    "Logged in using ChatGPT"
                }
            };
            ProbeOutput {
                exit_code: Some(0),
                stdout: stdout.into(),
                stderr: String::new(),
            }
        }
    }

    for (id, old, minimum, auth) in [
        ("claude_code", "1.9.99", "2.0.0", Some("auth")),
        ("codex", "0.119.99", "0.120.0", Some("login")),
        ("opencode_cli", "1.99.99", "2.0.0", None),
    ] {
        for version in [old, minimum] {
            let supported = version == minimum;
            let sign_in = if supported { auth } else { None };
            let probe = Arc::new(Probe {
                version,
                sign_in,
                checked: AtomicBool::new(false),
            });
            let discovery = AgentDiscovery::with_candidates(
                probe.clone(),
                BTreeMap::from([(id.to_owned(), vec![PathBuf::from("/fake/agent")])]),
            );
            let terminal = discovery.find_agent(id).await.unwrap();
            assert_eq!(terminal.signed_in, None);
            assert!(!probe.checked.load(Ordering::SeqCst));
            let result = discovery.probe_agent(id).await.unwrap();
            assert_eq!(result.usable(), supported);
            assert_eq!(result.signed_in, sign_in.map(|_| true));
            assert_eq!(probe.checked.load(Ordering::SeqCst), sign_in.is_some());
            if !supported {
                assert!(result.problem.contains(&format!("{minimum} or newer.")));
            }
        }
    }
}

#[tokio::test]
async fn installed_agents_discovery_acp_and_explicit_cleanup_consent() {
    // Version & sign-in parsing
    let v = parse_version("claude 2.1.45 (Claude Code)");
    assert_eq!(v.text, "2.1.45");
    assert_eq!(v.key, Some((2, 1, 45, 1)));
    assert_eq!(
        claude_sign_in_from(
            Some(0),
            r#"{"loggedIn":true,"subscriptionType":"Claude Team"}"#
        ),
        (Some(true), "Claude Team".to_owned())
    );
    assert_eq!(
        codex_sign_in_from(Some(0), "Logged in using ChatGPT"),
        (Some(true), "ChatGPT".to_owned())
    );
    assert_eq!(
        describe_choice("claude_code", "haiku"),
        "Claude Code · Haiku"
    );

    // Discovery picks newest candidate and checks min_version
    let probe = Arc::new(FakeProcessProbe::new());
    probe.register(
        "/old/claude",
        vec!["--version".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: "claude 1.0.0".to_owned(),
            stderr: String::new(),
        },
    );
    probe.register(
        "/new/claude",
        vec!["--version".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: "claude 2.2.0".to_owned(),
            stderr: String::new(),
        },
    );
    probe.register(
        "/new/claude",
        vec!["auth".to_owned(), "status".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: r#"{"loggedIn":true,"subscriptionType":"Pro"}"#.to_owned(),
            stderr: String::new(),
        },
    );

    let mut candidates = BTreeMap::new();
    candidates.insert(
        "claude_code".to_owned(),
        vec![PathBuf::from("/old/claude"), PathBuf::from("/new/claude")],
    );
    let discovery = AgentDiscovery::with_candidates(probe, candidates);
    let scan = discovery.scan_all(true).await;
    let claude = scan["claude_code"].as_ref().expect("claude discovered");
    assert_eq!(claude.version, "2.2.0");
    assert!(claude.usable());
    assert_eq!(claude.account, "Pro");

    // ACP protocol helpers: OpenWhisper identity, deny-all capabilities, model choices, refusals
    let info = acp_client_info();
    assert_eq!(info["title"], "RustyWhisper");
    assert_eq!(info["name"], "openwhisper");
    let caps = acp_client_capabilities();
    assert_eq!(caps["terminal"], json!(false));
    assert_eq!(caps["fs"]["writeTextFile"], json!(false));

    let req = AcpRequest::new(1, "initialize", json!({}));
    assert!(req.to_ndjson_line().unwrap().ends_with('\n'));
    assert!(matches!(
        parse_acp_line(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#).unwrap(),
        AcpIncoming::Response(_)
    ));
    assert!(matches!(
        parse_acp_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"delta":"hi"}}"#)
            .unwrap(),
        AcpIncoming::Notification(_)
    ));
    assert!(matches!(
        parse_acp_line(r#"{"jsonrpc":"2.0","id":9,"method":"fs/readTextFile","params":{}}"#)
            .unwrap(),
        AcpIncoming::AgentRequest(_)
    ));
    assert!(acp_refusal_response(9, "fs/readTextFile").contains("RustyWhisper refuses"));

    let models = acp_model_choices(&json!({
        "configOptions": [{
            "id": "model",
            "options": [{
                "group": "OpenAI",
                "options": [{ "value": "gpt-5", "name": "GPT-5" }]
            }]
        }]
    }));
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].label, "GPT-5");

    // Lockdown CLI argv builders
    let pass_req = ow_ai::agents::PassRequest {
        agent_id: "claude_code".to_owned(),
        system_prompt: "Clean up".to_owned(),
        user_prompt: "hello".to_owned(),
        model: "haiku".to_owned(),
        effort: "low".to_owned(),
        timeout_s: 30.0,
        cancel: CancelToken::new(),
        tools: vec![json!({"name": "patch_state", "description": "Update state"})],
    };
    let claude_argv = build_claude_headless_argv(&pass_req);
    assert!(claude_argv.contains(&"--strict-mcp-config".to_owned()));
    assert!(claude_argv.contains(&"--tools".to_owned()));
    let codex_argv = build_codex_headless_argv(&pass_req);
    assert!(codex_argv.contains(&"read-only".to_owned()));
    assert!(codex_argv.contains(&"shell_tool=false".to_owned()));
    assert!(
        tool_contract(&pass_req.tools, "Claude Code", "mcp__openwhisper__", "")
            .contains("mcp__openwhisper__patch_state")
    );

    // Explicit consent & scope (`a13-cleanup-agent-apply-and-consent`, `a04-agent-cleanup-scope`)
    let mut settings = settings_from(json!({}));
    assert!(matches!(
        apply_cleanup_runner(&mut settings, "claude_code", "haiku", None),
        Err(AiError::ConsentRequired(_))
    ));
    assert!(!cleanup_agent_authorized(&settings, "claude_code"));

    // Wrong agent confirmation rejected
    assert!(apply_cleanup_runner(&mut settings, "claude_code", "haiku", Some("codex")).is_err());
    // Named confirmation succeeds
    apply_cleanup_runner(&mut settings, "claude_code", "haiku", Some("claude_code")).unwrap();
    assert!(cleanup_agent_authorized(&settings, "claude_code"));

    assert_eq!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Hotkey),
            false
        ),
        AgentScopeDecision::AllowMinimalScope
    );
    assert!(matches!(
        evaluate_agent_cleanup_scope(&settings, "claude_code", CleanupOrigin::CommandMode, false),
        AgentScopeDecision::Deny(_)
    ));
    assert!(matches!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Api),
            false
        ),
        AgentScopeDecision::Deny(_)
    ));

    // Switching back to OpenRouter clears agent consent
    apply_cleanup_runner(&mut settings, "openrouter", "openrouter/free", None).unwrap();
    assert!(!cleanup_agent_authorized(&settings, "claude_code"));
}

#[tokio::test]
async fn command_mode_caret_deadline_selection_guards_and_agent_cleanup_scope() {
    // 1. 0.4 s caret-context deadline (tested with tight 40ms deadline vs 200ms slow port)
    let slow_caret = Arc::new(FakeCaretContextPort::new(Some(FocusSnapshot {
        selected_text: Some("slow".to_owned()),
        ..FocusSnapshot::default()
    })));
    slow_caret.set_delay(Duration::from_millis(200));
    let clip = Arc::new(FakeClipboardSelectionPort::new(Some(
        "clipboard fallback".to_owned(),
    )));

    let started = Instant::now();
    let (snap, sel) = read_selection(
        slow_caret.as_ref(),
        clip.as_ref(),
        Duration::from_millis(40),
    )
    .await;
    assert!(started.elapsed() < Duration::from_millis(160));
    assert!(snap.is_none());
    assert_eq!(sel, SelectionValue::Text("clipboard fallback".to_owned()));

    // 2. Password field and excluded app refuse without touching clipboard
    let pw_caret = FakeCaretContextPort::new(Some(FocusSnapshot {
        is_password_field: true,
        ..FocusSnapshot::default()
    }));
    let clip_guard = FakeClipboardSelectionPort::new(Some("secret".to_owned()));
    let (_, pw_sel) = read_selection(&pw_caret, &clip_guard, Duration::from_millis(100)).await;
    assert_eq!(
        pw_sel,
        SelectionValue::Unread(PASSWORD_FIELD_MESSAGE.to_owned())
    );
    assert_eq!(clip_guard.copy_call_count(), 0);

    // 3. Terminal skips Ctrl+C completely
    let term_caret = FakeCaretContextPort::new(Some(FocusSnapshot {
        identity: Some(FocusIdentity {
            app_id: "WindowsTerminal.exe".to_owned(),
            app_name: "Windows Terminal".to_owned(),
            window_title: None,
            is_self: false,
        }),
        ..FocusSnapshot::default()
    }));
    let (_, term_sel) = read_selection(&term_caret, &clip_guard, Duration::from_millis(100)).await;
    assert_eq!(term_sel, SelectionValue::Text(String::new()));
    assert_eq!(clip_guard.copy_call_count(), 0);

    // 4. Held modifiers refuse before copying
    let plain_caret = FakeCaretContextPort::new(None);
    let held_clip = FakeClipboardSelectionPort::new(Some("hello".to_owned()));
    held_clip.set_modifiers_held(true);
    let (_, held_sel) = read_selection(&plain_caret, &held_clip, Duration::from_millis(100)).await;
    assert_eq!(
        held_sel,
        SelectionValue::Unread(KEYS_HELD_MESSAGE.to_owned())
    );

    // 5. Copy-line editor (VS Code) ignores single-line copy with trailing newline
    assert!(looks_like_copied_line("let x = 1;\r\n"));
    assert!(!looks_like_copied_line("line1\nline2\n"));
    let vscode_caret = FakeCaretContextPort::new(Some(FocusSnapshot {
        identity: Some(FocusIdentity {
            app_id: "Code.exe".to_owned(),
            app_name: "Visual Studio Code".to_owned(),
            window_title: None,
            is_self: false,
        }),
        ..FocusSnapshot::default()
    }));
    let line_clip = FakeClipboardSelectionPort::new(Some("    let x = 1;\n".to_owned()));
    let (_, vs_sel) = read_selection(&vscode_caret, &line_clip, Duration::from_millis(100)).await;
    assert_eq!(vs_sel, SelectionValue::Text(String::new()));

    // 6. CommandPipeline rewrite + transform
    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_text_reply("Shorter version.");
    let cleaner = Arc::new(TranscriptCleanupClient::new(
        mock_llm.clone(),
        builtin_profile("openrouter").unwrap(),
        "openrouter/free",
        "key",
        ReasoningEffort::Off,
    ));
    let uia_caret = Arc::new(FakeCaretContextPort::new(Some(FocusSnapshot {
        selected_text: Some("A very long verbose sentence that needs trimming.".to_owned()),
        ..FocusSnapshot::default()
    })));
    let pipeline = CommandPipeline::new(Some(cleaner.clone()), uia_caret, clip.clone());
    let cmd_res = pipeline
        .run_command_mode(
            "make it shorter",
            &settings_from(json!({})),
            &CancelToken::new(),
        )
        .await
        .expect("command mode rewrite");
    assert_eq!(cmd_res.text, "Shorter version.");
    assert!(!cmd_res.inserted_without_selection);

    mock_llm.push_text_reply("Polished sentence.");
    let tr_res = pipeline
        .run_transform_by_id("polish", &settings_from(json!({})), &CancelToken::new())
        .await
        .expect("polish transform");
    assert_eq!(tr_res.text, "Polished sentence.");

    // 7. CleanupStage with approved installed agent keeps dictionary, learned rules, and caret text LOCAL (`a04-agent-cleanup-scope`)
    let fake_agent = Arc::new(FakeAgentRunner::new());
    fake_agent.register_agent(InstalledAgent {
        id: "claude_code".to_owned(),
        path: PathBuf::from("/usr/bin/claude"),
        version: "2.2.0".to_owned(),
        account: "Team".to_owned(),
        signed_in: Some(true),
        problem: String::new(),
    });
    fake_agent.push_outcome(PassOutcome {
        ok: true,
        text: "Hello ksenya from [[S1]].".to_owned(),
        error: String::new(),
        usage: json!({}),
        canceled: false,
    });

    let agent_settings = settings_from(json!({
        "transcript_cleanup_enabled": true,
        "transcript_cleanup_level": "medium",
        "transcript_cleanup_provider": "claude_code",
        "transcript_cleanup_model": "haiku",
        "cleanup_agent_consent": "claude_code",
        "app_context_read_text": true,
        "transcript_cleanup_rules": ["SECRET_LEARNED_RULE"],
        "dictation_dictionary": [{
            "id": "d1",
            "term": "Ksenia",
            "starred": true,
            "heard": ["ksenya"]
        }],
        "dictation_snippets": [{
            "id": "s1",
            "trigger": "my company",
            "text": "RustyWhisper Labs",
            "formatted": false
        }]
    }));
    let stage = CleanupStage::new(Some(cleaner.clone()), Some(fake_agent.clone()));
    let outcome = stage
        .run(
            "um hello ksenya from my company",
            &CleanupStageInput {
                settings: agent_settings,
                origin: CleanupOrigin::LocalDictation(JobSource::Hotkey),
                snapshot: Some(FocusSnapshot {
                    text_before: Some("SECRET_SURROUNDING_CARET_TEXT".to_owned()),
                    ..FocusSnapshot::default()
                }),
                profile: None,
                batch_context: None,
                timeout_s: None,
                cancel: CancelToken::new(),
                allow_ai: true,
                changed_by_program: false,
            },
        )
        .await;

    // Verify dictionary applied AFTER agent returned, and snippet expanded!
    assert_eq!(outcome.text, "Hello Ksenia from RustyWhisper Labs.");
    assert!(outcome.failure.is_none());

    // Verify NOTHING private leaked into the installed agent request!
    let sent = fake_agent.recorded_requests();
    assert_eq!(sent.len(), 1);
    assert!(
        !sent[0]
            .system_prompt
            .contains("SECRET_SURROUNDING_CARET_TEXT")
    );
    assert!(!sent[0].system_prompt.contains("SECRET_LEARNED_RULE"));
    assert!(!sent[0].system_prompt.contains("Ksenia"));
    assert!(!sent[0].user_prompt.contains("Ksenia"));
    assert!(sent[0].user_prompt.contains("[[S1]]"));

    // 8. Batch cleanup orchestration (Sequential combined)
    mock_llm.push_text_reply("Combined cleaned transcript.");
    let batch_stage = CleanupStage::new(Some(cleaner), None);
    let batch_req = BatchCleanupRequest {
        items: vec![
            BatchCleanupItem {
                source_name: "part1.wav".to_owned(),
                raw_text: "hello from part one".to_owned(),
            },
            BatchCleanupItem {
                source_name: "part2.wav".to_owned(),
                raw_text: "and part two".to_owned(),
            },
        ],
        relation: BatchRelation::Sequential,
        custom_instructions: String::new(),
        custom_combine: false,
    };
    let batch_out = run_batch_cleanup(
        &batch_stage,
        &batch_req,
        &settings_from(json!({
            "transcript_cleanup_enabled": true,
            "transcript_cleanup_provider": "openrouter",
            "transcript_cleanup_model": "openrouter/free"
        })),
        None,
        &CancelToken::new(),
    )
    .await;
    assert_eq!(
        batch_out.combined.as_ref().unwrap().text,
        "Combined cleaned transcript."
    );
    assert_eq!(batch_out.source_label, "2 files: part1.wav, part2.wav");
    assert_eq!(
        batch_source_name(
            &[
                "alpha_recording.wav".to_owned(),
                "beta_recording.wav".to_owned(),
                "gamma_recording.wav".to_owned()
            ],
            36
        ),
        "3 files: alpha_recording.wav, +2 more"
    );
    assert!(
        format_batch_transcript(&[("a.wav".to_owned(), "hello".to_owned())])
            .contains("## a.wav\n\nhello")
    );
    let _ = fake_agent.list_models("claude_code").await;
}

#[tokio::test]
async fn cli_agent_runner_codex_jsonl_mcp_config_and_list_models() {
    use ow_ai::agents::{
        CliAgentRunner, McpServerConfig, PassRequest, build_claude_headless_argv_with_mcp,
        build_claude_mcp_config, build_codex_headless_argv_with_mcp, build_opencode_mcp_servers,
        parse_claude_answer, parse_codex_answer,
    };

    // 1. Codex JSONL parsing + real token usage extraction
    let codex_jsonl = concat!(
        r#"{"type":"thread.started","thread_id":"t1"}"#,
        "\n",
        r#"{"type":"item.completed","item":{"type":"mcp_tool_call","tool":"patch_state"}}"#,
        "\n",
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Updated 2 decisions."}}"#,
        "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":300,"cached_input_tokens":200,"output_tokens":30}}"#,
        "\n"
    );
    let ok = parse_codex_answer(codex_jsonl, "");
    assert!(ok.ok);
    assert_eq!(ok.text, "Updated 2 decisions.");
    assert_eq!(ok.usage["input_tokens"], 300);
    assert_eq!(ok.usage["cached_input_tokens"], 200);
    assert_eq!(ok.usage["output_tokens"], 30);
    assert_eq!(ok.usage["total_tokens"], 330);

    let failed = parse_codex_answer(
        r#"{"type":"turn.failed","error":{"message":"{\"error\":{\"message\":\"Model overloaded\"}}"}}"#,
        "",
    );
    assert!(!failed.ok);
    assert_eq!(failed.error, "Model overloaded");

    // Claude JSON answer + usage extraction
    let claude_ok = parse_claude_answer(
        r#"{"type":"result","subtype":"success","is_error":false,"result":"All set.","usage":{"input_tokens":100,"cache_creation_input_tokens":7,"output_tokens":20}}"#,
        "",
    );
    assert!(claude_ok.ok);
    assert_eq!(claude_ok.text, "All set.");
    assert_eq!(claude_ok.usage["input_tokens"], 100);
    assert_eq!(claude_ok.usage["output_tokens"], 20);
    assert_eq!(claude_ok.usage["total_tokens"], 127);

    // 2. MCP config propagation for Claude, Codex, and OpenCode
    let mcp = McpServerConfig {
        url: "http://127.0.0.1:43210/mcp/tok123".to_owned(),
        bearer_token: Some("tok123".to_owned()),
    };
    let claude_cfg = build_claude_mcp_config(&mcp);
    assert_eq!(
        claude_cfg["mcpServers"]["openwhisper"]["url"],
        "http://127.0.0.1:43210/mcp/tok123"
    );
    assert_eq!(
        claude_cfg["mcpServers"]["openwhisper"]["headers"]["Authorization"],
        "Bearer tok123"
    );
    let oc_servers = build_opencode_mcp_servers(Some(&mcp));
    assert_eq!(oc_servers[0]["name"], "openwhisper");
    assert_eq!(oc_servers[0]["url"], "http://127.0.0.1:43210/mcp/tok123");
    assert_eq!(oc_servers[0]["headers"][0]["value"], "Bearer tok123");

    let req = PassRequest {
        agent_id: "codex".to_owned(),
        system_prompt: "Sys".to_owned(),
        user_prompt: "User".to_owned(),
        model: "gpt-5".to_owned(),
        effort: "low".to_owned(),
        timeout_s: 10.0,
        cancel: CancelToken::new(),
        tools: Vec::new(),
    };
    let codex_argv = build_codex_headless_argv_with_mcp(&req, Some(&mcp));
    assert!(codex_argv.contains(&"--json".to_owned()));
    assert!(
        codex_argv
            .iter()
            .any(|a| a == r#"mcp_servers.openwhisper.url="http://127.0.0.1:43210/mcp/tok123""#)
    );
    assert!(
        codex_argv
            .iter()
            .any(|a| a == r#"mcp_servers.openwhisper.http_headers.Authorization="Bearer tok123""#)
    );

    let claude_argv =
        build_claude_headless_argv_with_mcp(&req, Some(std::path::Path::new("/tmp/mcp.json")));
    assert!(
        claude_argv
            .windows(2)
            .any(|w| w == ["--mcp-config", "/tmp/mcp.json"])
    );

    // 3. Codex list_models reads models_cache.json and falls back when empty
    let codex_tmp = tempfile::tempdir().expect("tempdir");
    let empty_runner = CliAgentRunner::new(Arc::new(AgentDiscovery::with_candidates(
        Arc::new(FakeProcessProbe::new()),
        BTreeMap::new(),
    )))
    .with_codex_dir(codex_tmp.path());
    let empty_models = empty_runner.list_models("codex").await;
    assert_eq!(empty_models.len(), 1);
    assert_eq!(empty_models[0].value, "");

    std::fs::write(
        codex_tmp.path().join("models_cache.json"),
        r#"{"models":[{"slug":"gpt-6-sol","display_name":"GPT-6 Sol","visibility":"list"},{"slug":"secret","display_name":"Hidden","visibility":"hide"}]}"#,
    )
    .expect("write models_cache.json");
    let cached_models = empty_runner.list_models("codex").await;
    assert_eq!(cached_models.len(), 2);
    assert_eq!(cached_models[0].value, "");
    assert_eq!(cached_models[1].value, "gpt-6-sol");
    assert_eq!(cached_models[1].label, "GPT-6 Sol");
}

#[cfg(unix)]
#[tokio::test]
async fn cli_agent_runner_executes_opencode_acp_handshake_and_codex_process() {
    use std::os::unix::fs::PermissionsExt;

    use ow_ai::agents::{CliAgentRunner, McpServerConfig, PassRequest};

    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Fake OpenCode ACP binary speaking initialize -> session/new -> session/set_config_option -> session/prompt
    let oc_script = tmp.path().join("fake_opencode");
    std::fs::write(
        &oc_script,
        r#"#!/usr/bin/env python3
import json, sys

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.exit(2)

session_seen = False
model_seen = None
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {}
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}}), flush=True)
    elif method == "session/new":
        assert "cwd" in params and params["cwd"]
        mcp = params.get("mcpServers") or []
        session_seen = True
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": "sess_abc",
                "mcpCount": len(mcp),
                "configOptions": [{
                    "id": "model",
                    "options": [
                        {"value": "prov/fast", "name": "Fast Model"},
                        {"value": "prov/deep", "name": "Deep Model"},
                    ]
                }]
            }
        }), flush=True)
    elif method == "session/set_config_option":
        assert params.get("sessionId") == "sess_abc"
        if params["configId"] == "model":
            model_seen = params.get("value")
            effort_seen = None
        else:
            assert params["configId"] == "effort"
            effort_seen = params["value"]
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"configOptions": [
            {"id":"effort","options":[{"value":"high"}]}
        ]}}), flush=True)
    elif method == "session/prompt":
        assert effort_seen == "high"
        assert session_seen
        assert params.get("sessionId") == "sess_abc"
        # Exercise agent->client fs refusal before emitting chunks
        print(json.dumps({"jsonrpc": "2.0", "id": 99, "method": "fs/readTextFile", "params": {"path": "/etc/passwd"}}), flush=True)
        refusal = json.loads(sys.stdin.readline())
        assert "error" in refusal
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": f"ACP ok ({model_seen})"}
                }
            }
        }), flush=True)
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "stopReason": "end_turn",
                "usage": {"inputTokens": 40, "outputTokens": 10, "totalTokens": 50}
            }
        }), flush=True)
        break
"#,
    )
    .expect("write fake_opencode");
    std::fs::set_permissions(&oc_script, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake_opencode");

    // 2. Fake Codex binary validating --json and MCP flags and emitting JSONL
    let codex_script = tmp.path().join("fake_codex");
    std::fs::write(
        &codex_script,
        r#"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
assert "--json" in args, f"missing --json in {args}"
assert any("mcp_servers.openwhisper.url=" in a for a in args), f"missing mcp url in {args}"
print(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": "Codex MCP done."}}))
print(json.dumps({"type": "turn.completed", "usage": {"input_tokens": 120, "output_tokens": 25}}))
"#,
    )
    .expect("write fake_codex");
    std::fs::set_permissions(&codex_script, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake_codex");

    let probe = Arc::new(FakeProcessProbe::new());
    probe.register(
        oc_script.to_string_lossy().into_owned(),
        vec!["--version".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: "opencode 2.0.18".to_owned(),
            stderr: String::new(),
        },
    );
    probe.register(
        codex_script.to_string_lossy().into_owned(),
        vec!["--version".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: "codex-cli 0.163.0".to_owned(),
            stderr: String::new(),
        },
    );
    probe.register(
        codex_script.to_string_lossy().into_owned(),
        vec!["login".to_owned(), "status".to_owned()],
        ProbeOutput {
            exit_code: Some(0),
            stdout: "Logged in using ChatGPT".to_owned(),
            stderr: String::new(),
        },
    );

    let mut candidates = BTreeMap::new();
    candidates.insert("opencode_cli".to_owned(), vec![oc_script.clone()]);
    candidates.insert("codex".to_owned(), vec![codex_script.clone()]);
    let runner = CliAgentRunner::new(Arc::new(AgentDiscovery::with_candidates(probe, candidates)));

    // list_models("opencode_cli") probes ACP initialize + session/new and returns choices
    let oc_models = runner.list_models("opencode_cli").await;
    assert_eq!(oc_models.len(), 3);
    assert_eq!(oc_models[0].value, "");
    assert_eq!(oc_models[1].value, "prov/fast");
    assert_eq!(oc_models[2].value, "prov/deep");

    let mcp = McpServerConfig {
        url: "http://127.0.0.1:49999/mcp/tok".to_owned(),
        bearer_token: Some("tok".to_owned()),
    };

    // run_opencode_acp full handshake with session/new + session/set_config_option + session/prompt
    let oc_out = runner
        .run_pass_with_mcp(
            PassRequest {
                agent_id: "opencode_cli".to_owned(),
                system_prompt: "System".to_owned(),
                user_prompt: "Hello ACP".to_owned(),
                model: "prov/fast".to_owned(),
                effort: "high".into(),
                timeout_s: 10.0,
                cancel: CancelToken::new(),
                tools: Vec::new(),
            },
            Some(mcp.clone()),
        )
        .await;
    assert!(oc_out.ok, "unexpected ACP error: {}", oc_out.error);
    assert_eq!(oc_out.text, "ACP ok (prov/fast)");
    assert_eq!(oc_out.usage["input_tokens"], 40);
    assert_eq!(oc_out.usage["output_tokens"], 10);
    assert_eq!(oc_out.usage["total_tokens"], 50);

    // run_pass_with_mcp for Codex validates --json + MCP config + JSONL usage extraction
    let codex_out = runner
        .run_pass_with_mcp(
            PassRequest {
                agent_id: "codex".to_owned(),
                system_prompt: "System".to_owned(),
                user_prompt: "Hello Codex".to_owned(),
                model: "gpt-6-sol".to_owned(),
                effort: "low".to_owned(),
                timeout_s: 10.0,
                cancel: CancelToken::new(),
                tools: Vec::new(),
            },
            Some(mcp),
        )
        .await;
    assert!(codex_out.ok, "unexpected Codex error: {}", codex_out.error);
    assert_eq!(codex_out.text, "Codex MCP done.");
    assert_eq!(codex_out.usage["input_tokens"], 120);
    assert_eq!(codex_out.usage["output_tokens"], 25);
    assert_eq!(codex_out.usage["total_tokens"], 145);
}
