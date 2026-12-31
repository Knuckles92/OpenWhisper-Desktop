use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ow_automation::hooks::{
    BusEvent, EventBus, FakeProgramLauncher, FilterContext, FilterKind, FilterLeaseRegistry,
    FilterStage, HttpResponse, HttpTransportError, InMemorySecretStore, LABEL_CLAUDE_CHANNEL,
    LABEL_SSE, MockHttpTransport, ProgramHookConfig, ProgramHookEngine, ProgramOutput, SecretStore,
    TextFilterConfig, TextFilterPipeline, WebhookConfig, WebhookDispatcher, constant_time_eq,
    decode_secret, new_secret, sanitize_child_env, sign_payload, signed_headers,
    signed_headers_with_rotation, validate_secret_range, verify_signature, webhook_secret_name,
};
use ow_core::{AppEvent, AppSettings, EventsGapReason, JobId, JobSource};
use serde_json::json;

#[tokio::test]
async fn event_bus_replay_gap_and_forget_deleted_history() {
    let bus = EventBus::new(8, 0);

    // Non-replayable preview event gets a sequence number, reaches live subscribers,
    // and is NOT stored in the replay ring buffer.
    let mut live_sub = bus.subscribe(None, LABEL_SSE);
    assert_eq!(bus.subscriber_count(Some(LABEL_SSE)), 1);

    let preview = bus
        .publish_raw(
            "transcription.preview",
            json!({ "job_id": "job-preview", "text": "interim..." }),
            false,
        )
        .expect("publish preview");
    assert_eq!(preview.seq, 1);
    let recv_preview = live_sub
        .recv()
        .await
        .expect("no lag")
        .expect("live preview");
    assert_eq!(recv_preview.seq, 1);
    assert_eq!(bus.recent(10, None).len(), 0);

    // Publish transcription.completed + history.saved for entry "rec-secret",
    // plus a second transcription for "rec-keep".
    let completed_secret = bus
        .publish_raw(
            "transcription.completed",
            json!({
                "job_id": "job-secret",
                "text": "top secret password dictation",
                "source": "dictation",
            }),
            true,
        )
        .expect("publish completed");
    let saved_secret = bus
        .publish_raw(
            "history.saved",
            json!({
                "record_id": "rec-secret",
                "job_id": "job-secret",
                "text": "top secret password dictation",
            }),
            true,
        )
        .expect("publish saved secret");
    let saved_keep = bus
        .publish_raw(
            "history.saved",
            json!({
                "record_id": "rec-keep",
                "job_id": "job-keep",
                "text": "harmless grocery list",
            }),
            true,
        )
        .expect("publish saved keep");

    assert_eq!(completed_secret.seq, 2);
    assert_eq!(saved_secret.seq, 3);
    assert_eq!(saved_keep.seq, 4);

    // Before deletion, since(1) replays all 3 replayable events cleanly without a gap.
    let (replayed_before, gap_before) = bus.since(1, None);
    assert!(gap_before.is_none());
    assert_eq!(replayed_before.len(), 3);

    // Architecture amendment 17: deleting "rec-secret" forgets BOTH history.saved AND
    // the linked transcription.completed event by job_id, and advances the gap watermark.
    let removed = bus.forget_replayable_events("rec-secret");
    assert_eq!(removed, 2);

    let (replayed_after, gap_after) = bus.since(1, None);
    assert_eq!(gap_after, Some(EventsGapReason::Evicted));
    assert_eq!(replayed_after.len(), 1);
    assert_eq!(replayed_after[0].seq, saved_keep.seq);
    assert!(!replayed_after[0].data.to_string().contains("top secret"));

    // Per-type gap isolation: a subscriber only interested in "action.ran" was NOT affected
    // by deleting "history.saved" / "transcription.completed".
    let only_actions: HashSet<String> = ["action.ran".to_owned()].into_iter().collect();
    let (action_replay, action_gap) = bus.since(1, Some(&only_actions));
    assert!(action_replay.is_empty());
    assert!(action_gap.is_none());

    // Future cursor (> last_seq) signals Restarted gap and replays current session's buffer.
    let (future_replay, future_gap) = bus.since(999, None);
    assert_eq!(future_replay.len(), 1);
    assert_eq!(future_replay[0].seq, saved_keep.seq);
    assert_eq!(future_gap, Some(EventsGapReason::Restarted));

    // Dropping subscription decrements label counter via RAII.
    drop(live_sub);
    assert_eq!(bus.subscriber_count(Some(LABEL_SSE)), 0);

    // Multiple labels tracked independently.
    let _chan_sub = bus.subscribe(None, LABEL_CLAUDE_CHANNEL);
    assert_eq!(bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)), 1);
    assert_eq!(bus.subscriber_count(Some(LABEL_SSE)), 0);

    // clear_replay_buffer drops all remaining buffered events and marks gap.
    bus.clear_replay_buffer();
    assert!(bus.recent(10, None).is_empty());
    let (_, cleared_gap) = bus.since(0, None);
    assert_eq!(cleared_gap, Some(EventsGapReason::Evicted));
}

#[test]
fn event_bus_eviction_and_app_event_conversion() {
    let bus = EventBus::new(3, 0);
    for idx in 0..5 {
        bus.publish_raw("action.ran", json!({ "idx": idx }), true)
            .expect("publish");
    }
    let (events, gap) = bus.since(0, None);
    assert_eq!(gap, Some(EventsGapReason::Evicted));
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].seq, 3);
    assert_eq!(events[2].seq, 5);

    // Typed AppEvent publication preserves OpenWhisper snake_case wire type.
    let ev = bus.publish_app_event(AppEvent::RecordingStarted {
        job_id: JobId::from("job-1"),
        mode: "dictation".to_owned(),
        action_id: None,
        source: JobSource::Hotkey,
        route: "dictation".to_owned(),
    });
    assert_eq!(ev.event_type, "recording.started");
    assert_eq!(ev.data["job_id"], "job-1");

    let gap_ev = BusEvent::gap(2, EventsGapReason::Evicted);
    assert_eq!(gap_ev.event_type, "events.gap");
    assert_eq!(gap_ev.data["reason"], "evicted");
    assert_eq!(gap_ev.data["missed_from_seq"], 2);
}

#[test]
fn standard_webhooks_hmac_signing_verification_and_rotation() {
    let secret = new_secret();
    assert!(secret.starts_with("whsec_"));
    assert!(validate_secret_range(&secret, 16, 128).is_ok());
    assert_eq!(decode_secret(&secret).expect("decode").len(), 24);

    let msg_id = "msg_test_12345";
    let ts = 1_750_000_000_i64;
    let body = br#"{"event":"history.saved","text":"hello"}"#;

    let headers = signed_headers(&secret, msg_id, body, Some(ts)).expect("signed headers");
    assert_eq!(headers["webhook-id"], msg_id);
    assert_eq!(headers["webhook-timestamp"], ts.to_string());
    assert!(headers["webhook-signature"].starts_with("v1,"));

    // Valid signature passes.
    assert!(verify_signature(
        &secret,
        &headers,
        body,
        300,
        Some(ts + 30)
    ));

    // Tampered body fails.
    assert!(!verify_signature(
        &secret,
        &headers,
        br#"{"event":"history.saved","text":"tampered"}"#,
        300,
        Some(ts + 30),
    ));

    // Expired timestamp fails.
    assert!(!verify_signature(
        &secret,
        &headers,
        body,
        300,
        Some(ts + 500)
    ));

    // Rotation carries both current and previous signatures separated by space.
    let new_sec = new_secret();
    let rotated = signed_headers_with_rotation(&new_sec, Some(&secret), msg_id, body, Some(ts))
        .expect("rotated headers");
    assert!(rotated["webhook-signature"].contains(' '));
    assert!(verify_signature(&new_sec, &rotated, body, 300, Some(ts)));
    assert!(verify_signature(&secret, &rotated, body, 300, Some(ts)));

    // Invalid secret rejected.
    assert!(sign_payload("not-a-whsec", msg_id, ts, body).is_err());
    assert!(constant_time_eq(b"secret-token", b"secret-token"));
    assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
    assert!(!constant_time_eq(b"short", b"longer"));
}

#[tokio::test]
async fn webhook_dispatcher_signs_retries_and_rejects_redirects() {
    let transport = Arc::new(MockHttpTransport::new());
    let secrets = Arc::new(InMemorySecretStore::new());
    let dispatcher = WebhookDispatcher::new(transport.clone(), secrets.clone())
        .with_retry_delays(vec![Duration::from_millis(1), Duration::from_millis(1)]);

    let hook = WebhookConfig {
        id: "wh-1".to_owned(),
        name: "My Webhook".to_owned(),
        url: "https://example.test/hook".to_owned(),
        events: vec!["history.saved".to_owned()],
        enabled: true,
    };
    let secret = new_secret();
    secrets
        .set_secret(&webhook_secret_name(&hook.id), &secret)
        .expect("store secret");

    // 1st attempt: 429 with Retry-After, 2nd attempt: timeout, 3rd attempt: 200 OK.
    let mut headers_429 = BTreeMap::new();
    headers_429.insert("retry-after".to_owned(), "0".to_owned());
    transport.push_response(Ok(HttpResponse {
        status: 429,
        headers: headers_429,
        body: b"slow down".to_vec(),
    }));
    transport.push_response(Err(HttpTransportError::Timeout));
    transport.push_status(200, br#"{"ok":true}"#.to_vec());

    let event = BusEvent {
        id: "evt_001".to_owned(),
        seq: 1,
        v: 1,
        event_type: "history.saved".to_owned(),
        time: "2026-01-01T00:00:00.000Z".to_owned(),
        data: json!({ "record_id": "rec-1", "text": "hello world" }),
        app_event: None,
        entry_ids: Vec::new(),
    };

    let record = dispatcher.deliver_event(&hook, &event).await;
    assert!(record.ok);
    assert_eq!(record.status, Some(200));
    assert_eq!(record.attempt, 3);

    // Every request carried a valid Standard Webhooks HMAC signature.
    let reqs = transport.captured_requests();
    assert_eq!(reqs.len(), 3);
    for req in &reqs {
        let ts: i64 = req.headers["webhook-timestamp"]
            .parse()
            .expect("numeric timestamp");
        assert!(verify_signature(
            &secret,
            &req.headers,
            &req.body,
            300,
            Some(ts)
        ));
    }

    // 3xx redirect is refused immediately without retrying.
    transport.push_status(302, Vec::new());
    let redirect_rec = dispatcher.send_test(&hook).await;
    assert!(!redirect_rec.ok);
    assert_eq!(redirect_rec.status, Some(302));
    assert_eq!(redirect_rec.attempt, 1);

    // Delivery history records every attempt, newest first (3 attempts + 1 test redirect = 4).
    let history = dispatcher.deliveries(&hook.id);
    assert_eq!(history.len(), 4);
    assert_eq!(history[0].event_type, "webhook.test");
    assert_eq!(history[1].event_type, "history.saved");
}

#[tokio::test]
async fn program_hook_engine_sanitizes_env_and_runs_fakes() {
    let mut raw_env = BTreeMap::new();
    raw_env.insert("PATH".to_owned(), "/usr/bin".to_owned());
    raw_env.insert("OPENWHISPER_API_TOKEN".to_owned(), "secret-tok".to_owned());
    raw_env.insert("OPENAI_API_KEY".to_owned(), "sk-secret".to_owned());
    raw_env.insert(
        "OPENWHISPER_WEBHOOK_SECRET_1".to_owned(),
        "whsec_abc".to_owned(),
    );
    raw_env.insert("SAFE_VAR".to_owned(), "keep-me".to_owned());

    let clean = sanitize_child_env(&raw_env, &BTreeMap::new());
    assert_eq!(clean.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert_eq!(clean.get("SAFE_VAR").map(String::as_str), Some("keep-me"));
    assert!(!clean.contains_key("OPENWHISPER_API_TOKEN"));
    assert!(!clean.contains_key("OPENAI_API_KEY"));
    assert!(!clean.contains_key("OPENWHISPER_WEBHOOK_SECRET_1"));

    let launcher = Arc::new(FakeProgramLauncher::new());
    launcher.push_output(ProgramOutput {
        exit_code: Some(0),
        stdout: b"ok".to_vec(),
        elapsed_ms: 5,
        error: None,
    });
    launcher.push_output(ProgramOutput {
        exit_code: Some(2),
        stdout: Vec::new(),
        elapsed_ms: 5,
        error: None,
    });

    let engine = ProgramHookEngine::new(launcher.clone());
    let hook = ProgramHookConfig {
        id: "prog-1".to_owned(),
        name: "Logger".to_owned(),
        program: "/usr/local/bin/log-hook".to_owned(),
        args: vec!["--json".to_owned()],
        events: vec!["history.saved".to_owned()],
        enabled: true,
        timeout_s: 5,
    };
    let ev = BusEvent {
        id: "evt_42".to_owned(),
        seq: 42,
        v: 1,
        event_type: "history.saved".to_owned(),
        time: "2026-01-01T00:00:00.000Z".to_owned(),
        data: json!({ "text": "recorded text" }),
        app_event: None,
        entry_ids: Vec::new(),
    };

    let ok_rec = engine.run_event(&hook, &ev).await;
    assert!(ok_rec.ok);
    assert_eq!(ok_rec.exit_code, Some(0));

    let fail_rec = engine.run_test(&hook).await;
    assert!(!fail_rec.ok);
    assert_eq!(fail_rec.exit_code, Some(2));

    let specs = launcher.captured_specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(
        specs[0]
            .env
            .get("OPENWHISPER_EVENT_TYPE")
            .map(String::as_str),
        Some("history.saved")
    );
    assert_eq!(
        specs[0].env.get("OPENWHISPER_EVENT_ID").map(String::as_str),
        Some("evt_42")
    );
    assert_eq!(
        specs[0]
            .env
            .get("OPENWHISPER_EVENT_SEQ")
            .map(String::as_str),
        Some("42")
    );
}

#[test]
fn stopped_filter_listener_cannot_restore_leases_or_modify_a_restarted_listener() {
    let pipeline = FilterLeaseRegistry::new();
    let register = |api: &FilterLeaseRegistry| {
        api.register_lease(
            "http://127.0.0.1:9000/filter",
            FilterStage::BeforeCleanup,
            500,
            None,
        )
    };
    let first = pipeline.for_listener();
    let pending = first.clone();
    register(&first).unwrap();
    assert_eq!(pipeline.list_leases().len(), 1);
    first.close_listener();
    assert!(pipeline.list_leases().is_empty());
    assert!(register(&pending).is_err());
    let second = pipeline.for_listener();
    let next = register(&second).unwrap();
    pending.close_listener();
    assert!(register(&pending).is_err());
    assert!(pending.renew_lease(&next.id).is_err());
    assert!(!pending.drop_lease(&next.id));
    assert_eq!(pipeline.list_leases(), vec![next]);
}

#[tokio::test]
async fn text_filter_leases_and_pipeline_rewrite_cancel_and_failure() {
    let leases = FilterLeaseRegistry::new();

    // Non-loopback callback URL is rejected.
    assert!(
        leases
            .register_lease(
                "https://evil.example/filter",
                FilterStage::AfterCleanup,
                500,
                None
            )
            .is_err()
    );

    // Loopback callback URL succeeds and can be renewed and dropped.
    let lease = leases
        .register_lease(
            "http://127.0.0.1:9999/filter",
            FilterStage::AfterCleanup,
            500,
            None,
        )
        .expect("register loopback lease");
    assert_eq!(leases.list_leases().len(), 1);
    let renewed = leases.renew_lease(&lease.id).expect("renew lease");
    assert!(renewed.expires_at >= lease.expires_at);

    // Pipeline runs saved program filter + leased HTTP filter in order.
    let transport = Arc::new(MockHttpTransport::new());
    let launcher = Arc::new(FakeProgramLauncher::new());
    let bus = EventBus::new(16, 0);

    let mut settings = AppSettings::default();
    settings.automation.api_text_filters = true;
    let saved_filter = TextFilterConfig {
        id: "flt-prog".to_owned(),
        name: "Uppercase".to_owned(),
        kind: FilterKind::Program,
        stage: FilterStage::AfterCleanup,
        url: String::new(),
        program: "/usr/bin/my-filter".to_owned(),
        args: Vec::new(),
        timeout_ms: 500,
        enabled: true,
    };
    settings.automation.automation_filters = vec![serde_json::to_value(&saved_filter).unwrap()];

    // Program filter rewrites text, leased HTTP filter rewrites it further.
    launcher.push_output(ProgramOutput {
        exit_code: Some(0),
        stdout: b"STEP ONE".to_vec(),
        elapsed_ms: 5,
        error: None,
    });
    transport.push_status(200, br#"{"text":"STEP TWO"}"#.to_vec());

    let pipeline = TextFilterPipeline::new(
        transport.clone(),
        launcher.clone(),
        leases.clone(),
        bus.clone(),
    );
    let ctx = FilterContext {
        job_id: "job-flt-1".to_owned(),
        mode: "dictation".to_owned(),
        action_id: None,
        app: None,
        language: Some("en".to_owned()),
    };

    let outcome = pipeline
        .apply(FilterStage::AfterCleanup, "original", &ctx, &settings, true)
        .await;
    assert_eq!(outcome.text, "STEP TWO");
    assert!(!outcome.canceled);
    assert!(outcome.changed);
    assert!(outcome.program_changed);

    // HTTP filter returning {"cancel": true} cancels dictation.
    launcher.push_output(ProgramOutput {
        exit_code: Some(0),
        stdout: Vec::new(), // empty stdout -> keep
        elapsed_ms: 5,
        error: None,
    });
    transport.push_status(200, br#"{"cancel":true}"#.to_vec());
    let canceled = pipeline
        .apply(FilterStage::AfterCleanup, "keep me", &ctx, &settings, true)
        .await;
    assert!(canceled.canceled);

    // Filter timeout emits filter.failed on the EventBus without corrupting text.
    launcher.push_output(ProgramOutput {
        exit_code: None,
        stdout: Vec::new(),
        elapsed_ms: 500,
        error: Some("Timed out".to_owned()),
    });
    transport.push_status(204, Vec::new());
    let failed = pipeline
        .apply(
            FilterStage::AfterCleanup,
            "untouched text",
            &ctx,
            &settings,
            true,
        )
        .await;
    assert_eq!(failed.text, "untouched text");
    assert!(!failed.canceled);
    assert!(
        bus.recent(10, None)
            .iter()
            .any(|e| e.event_type == "filter.failed")
    );

    assert!(leases.drop_lease(&lease.id));
    assert!(leases.list_leases().is_empty());
}

#[tokio::test]
async fn saved_and_leased_filters_share_one_budget_per_stage() {
    use ow_automation::hooks::filters::{FilterSet, FilterStageRun};

    let stage = FilterStage::BeforeCleanup;
    let leases = FilterLeaseRegistry::new();
    let lease = leases
        .register_lease("http://127.0.0.1:9/lease", stage, 500, None)
        .unwrap();
    let mut settings = AppSettings::default();
    settings.automation.api_text_filters = true;
    settings.automation.automation_filters = vec![json!({
        "id":"first", "name":"Slow", "kind":"http", "stage":stage,
        "url":"http://127.0.0.1:9/saved"
    })];
    let ctx = FilterContext {
        mode: "dictation".into(),
        ..Default::default()
    };
    let web = Arc::new(MockHttpTransport::new());
    web.set_handler(|request| {
        if request.url.ends_with("/saved") {
            std::thread::sleep(request.timeout);
            return Err(HttpTransportError::Timeout);
        }
        Ok(HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: br#"{"text":"leased"}"#.to_vec(),
        })
    });
    let bus = EventBus::new(16, 0);
    let pipeline = TextFilterPipeline::new(
        web.clone(),
        Arc::new(FakeProgramLauncher::new()),
        leases,
        bus.clone(),
    )
    .with_stage_budget(Duration::from_millis(100));
    let mut run = FilterStageRun::new(stage);
    for set in [FilterSet::Saved, FilterSet::Leased] {
        let out = pipeline
            .apply_part(
                &mut run,
                set,
                "original",
                &ctx,
                &settings,
                std::future::pending(),
            )
            .await;
        assert_eq!(out.text, "original");
        assert!(!out.program_changed);
    }
    assert_eq!(web.captured_requests().len(), 1);
    let failures = bus.recent(10, None);
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[1].data["filter_id"], lease.id);
    assert_eq!(
        failures[1].data["reason"],
        "Skipped: this stage's 0.1 s for filters ran out"
    );

    let next = pipeline
        .apply_leased(stage, "new take", &ctx, &settings)
        .await;
    assert_eq!(next.text, "leased");
    assert!(next.program_changed);
}

#[tokio::test]
async fn automation_service_opt_in_start_stop_and_event_dispatch() {
    use std::net::{IpAddr, Ipv4Addr};

    use ow_automation::hooks::{
        AutomationService, LABEL_MCP_EVENTS, LABEL_PROGRAMS, LABEL_WEBHOOKS, ProgramHookRunner,
    };
    use ow_automation::mcp::{MapHostResolver, McpEventsManager, ORIGIN_LOCAL};

    let bus = EventBus::new(32, 0);

    // Configure one enabled webhook, one disabled webhook, one enabled program hook, and MCP Events.
    let mut settings = AppSettings::default();
    settings.automation.mcp_enabled = true;
    settings.automation.mcp_events_enabled = true;
    settings.automation.api_live_events = true;
    settings.automation.automation_webhooks = vec![
        serde_json::to_value(WebhookConfig {
            id: "wh-on".to_owned(),
            name: "Enabled Hook".to_owned(),
            url: "https://hooks.example.test/on".to_owned(),
            events: vec!["history.saved".to_owned()],
            enabled: true,
        })
        .unwrap(),
        serde_json::to_value(WebhookConfig {
            id: "wh-off".to_owned(),
            name: "Disabled Hook".to_owned(),
            url: "https://hooks.example.test/off".to_owned(),
            events: vec!["history.saved".to_owned()],
            enabled: false,
        })
        .unwrap(),
    ];
    settings.automation.automation_programs = vec![
        serde_json::to_value(ProgramHookConfig {
            id: "prog-on".to_owned(),
            name: "Enabled Program".to_owned(),
            program: "/usr/bin/echo".to_owned(),
            args: vec!["ok".to_owned()],
            events: vec!["history.saved".to_owned()],
            enabled: true,
            timeout_s: 5,
        })
        .unwrap(),
    ];

    let shared_settings = Arc::new(std::sync::Mutex::new(settings.clone()));
    let settings_provider: ow_automation::hooks::SettingsProvider = {
        let s = Arc::clone(&shared_settings);
        Arc::new(move || s.lock().expect("settings lock").clone())
    };

    let wh_transport = Arc::new(MockHttpTransport::new());
    wh_transport.set_handler(|_req| {
        Ok(HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: b"ok".to_vec(),
        })
    });
    let secrets = Arc::new(InMemorySecretStore::new());
    let webhooks = Arc::new(
        WebhookDispatcher::new(wh_transport.clone(), secrets.clone())
            .with_retry_delays(vec![Duration::from_millis(1)]),
    );

    let launcher = Arc::new(FakeProgramLauncher::new());
    let programs = Arc::new(ProgramHookRunner::new(launcher.clone()));

    let mcp_transport = Arc::new(MockHttpTransport::new());
    mcp_transport.set_handler(|req| {
        let parsed: serde_json::Value =
            serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let reply = if parsed.get("type").and_then(|v| v.as_str()) == Some("verification") {
            let ch = parsed["challenge"].as_str().unwrap_or("");
            serde_json::to_vec(&json!({ "challenge": ch })).unwrap()
        } else {
            b"ok".to_vec()
        };
        Ok(HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: reply,
        })
    });
    let mut resolver = MapHostResolver::new();
    resolver.insert(
        "mcp.example.test",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    );
    let mcp_events = Arc::new(
        McpEventsManager::new(mcp_transport.clone(), secrets, Arc::new(resolver))
            .with_retry_delays(vec![Duration::from_millis(1)]),
    );
    let mcp_secret = new_secret();
    mcp_events
        .subscribe(
            &json!({
                "name": "history.saved",
                "arguments": {},
                "delivery": {
                    "mode": "webhook",
                    "url": "https://mcp.example.test/events",
                    "secret": mcp_secret,
                },
            }),
            &settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("subscribe mcp event");
    let baseline_mcp_reqs = mcp_transport.captured_requests().len(); // verification challenge only

    let service = AutomationService::new(
        bus.clone(),
        settings_provider,
        Some(webhooks.clone()),
        Some(programs.clone()),
        Some(mcp_events.clone()),
    );

    // 1. Per `a19-hooks-not-started`, constructing AutomationService NEVER auto-starts or subscribes.
    assert!(!service.is_running());
    assert_eq!(bus.subscriber_count(None), 0);
    bus.publish_raw(
        "history.saved",
        json!({ "record_id": "pre-start", "text": "ignored" }),
        true,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(wh_transport.captured_requests().is_empty());
    assert!(launcher.captured_specs().is_empty());
    assert_eq!(mcp_transport.captured_requests().len(), baseline_mcp_reqs);

    // 2. Explicit start() subscribes all three engines and dispatches matching events.
    assert!(service.start());
    assert!(!service.start()); // idempotent
    assert!(service.is_running());
    assert_eq!(bus.subscriber_count(Some(LABEL_WEBHOOKS)), 1);
    assert_eq!(bus.subscriber_count(Some(LABEL_PROGRAMS)), 1);
    assert_eq!(bus.subscriber_count(Some(LABEL_MCP_EVENTS)), 1);

    // Non-matching event type is ignored.
    bus.publish_raw("recording.started", json!({}), true)
        .unwrap();
    // Matching event dispatches to enabled webhook, enabled program, and MCP event subscriber.
    bus.publish_raw(
        "history.saved",
        json!({ "record_id": "live-1", "text": "hello automation" }),
        true,
    )
    .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let wh_done = !wh_transport.captured_requests().is_empty();
        let prog_done = !launcher.captured_specs().is_empty();
        let mcp_done = mcp_transport.captured_requests().len() > baseline_mcp_reqs;
        if wh_done && prog_done && mcp_done {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for AutomationService dispatch"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Only the enabled webhook received the event (disabled webhook skipped).
    let wh_reqs = wh_transport.captured_requests();
    assert_eq!(wh_reqs.len(), 1);
    assert_eq!(wh_reqs[0].url, "https://hooks.example.test/on");
    assert_eq!(webhooks.deliveries("wh-on").len(), 1);
    assert!(webhooks.deliveries("wh-off").is_empty());

    // Program hook ran with OPENWHISPER_EVENT_TYPE=history.saved.
    let specs = launcher.captured_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(
        specs[0]
            .env
            .get("OPENWHISPER_EVENT_TYPE")
            .map(String::as_str),
        Some("history.saved")
    );
    assert_eq!(programs.runs("prog-on").len(), 1);

    // MCP event subscriber received the delivery.
    assert_eq!(
        mcp_transport.captured_requests().len(),
        baseline_mcp_reqs + 1
    );

    // 3. Explicit stop() unsubscribes and halts further deliveries.
    service.stop().await;
    assert!(!service.is_running());
    assert_eq!(bus.subscriber_count(None), 0);

    bus.publish_raw(
        "history.saved",
        json!({ "record_id": "post-stop", "text": "must not deliver" }),
        true,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(wh_transport.captured_requests().len(), 1);
    assert_eq!(launcher.captured_specs().len(), 1);
    assert_eq!(
        mcp_transport.captured_requests().len(),
        baseline_mcp_reqs + 1
    );
}
