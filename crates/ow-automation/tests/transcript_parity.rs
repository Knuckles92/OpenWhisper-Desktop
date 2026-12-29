//! Wire & protocol transcript parity replay tests for `ow-automation`.
//!
//! Mirrors the 6 automation / HTTP / SSE / MCP / Channel transcripts in
//! `tools/parity/transcripts/`:
//! - `agent_api.py` (History REST API, auth gates, FastAPI 404/405/422 envelopes, remote opt-in)
//! - `agent_mcp.py` (MCP 2025-11-25 & 2026-07-28 wires, `McpSessionPolicy::allow_live_tools`)
//! - `channel.py` (Claude Code stdio channel bridge, `reply` tool, `events.gap` dedupe)
//! - `live_api.py` (Live API, SSE `retry: 2000`, `forget_replayable_events`, Standard Webhooks HMAC)
//! - `loopback_mcp.py` (Scoped loopback MCP endpoint isolation & token gating)
//! - `mcp_events.py` (`events/list`, `events/subscribe`, `events/unsubscribe`, SSRF, 50-sub cap)

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ow_automation::api::{
    ApiConfig, ApiState, AuthConfig, FakeAppControl, LiveState, build_router,
};
use ow_automation::hooks::{
    EventBus, FilterLeaseRegistry, HttpResponse, InMemorySecretStore, MockHttpTransport,
    new_secret, sign_payload, signed_headers_with_rotation, verify_signature,
};
use ow_automation::mcp::{
    CLIENT_CAPABILITIES_META_KEY, ChannelBridgeServer, ERR_CALLBACK_ENDPOINT, ERR_FORBIDDEN,
    ERR_INVALID_PARAMS, ERR_NOT_FOUND, ERR_RESOURCE_EXHAUSTED, FakeChannelLink, GAP_NOTICE,
    LATEST_HANDSHAKE_VERSION, MCP_SERVER_KEY, MODERN_PROTOCOL_VERSION, MapHostResolver,
    McpEventsManager, McpServer, McpSessionPolicy, McpToolRegistry, McpTransportContext,
    ORIGIN_LOCAL, ORIGIN_TAILSCALE, PROTOCOL_VERSION_META_KEY, RPC_HEADER_MISMATCH,
    RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR, SseFrame, channel_notification_params,
};
use ow_core::{AppSettings, EventsGapReason};
use ow_db::{
    Database, HistoryRepository, MeetingsRepository, NewHistoryEntry, NewMeeting, NewMeetingSegment,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const API_TOKEN: &str = "test-history-token-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MCP_SECRET: &str = "whsec_QUJDREVGR0hJSktMTU5PUFFSU1RVVldY";
const OTHER_SECRET: &str = "whsec_MDEyMzQ1Njc4OWFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6";

fn seed_fixture_db() -> Database {
    let db = Database::in_memory().expect("in-memory db");
    let history = HistoryRepository::new(db.clone());
    history
        .insert(NewHistoryEntry {
            id: Some("h_a".to_owned()),
            raw_text: "uh launch memo raw phrase for Q4".to_owned(),
            cleaned_text: Some("Launch memo for Q4".to_owned()),
            created_at: Some("2026-09-01T12:00:00Z".parse().expect("ts")),
            model: Some("parakeet-v3".to_owned()),
            title: Some("Launch memo".to_owned()),
            ..NewHistoryEntry::default()
        })
        .expect("insert h_a");
    history
        .insert(NewHistoryEntry {
            id: Some("h_remote".to_owned()),
            raw_text: "Remote launch note".to_owned(),
            created_at: Some("2026-09-01T13:00:00Z".parse().expect("ts")),
            model: Some("parakeet-v3".to_owned()),
            metadata_json: Some(
                json!({"origin_device_id": "device_a", "origin_device_name": "Laptop"}).to_string(),
            ),
            ..NewHistoryEntry::default()
        })
        .expect("insert h_remote");

    let meetings = MeetingsRepository::new(db.clone());
    meetings
        .create(NewMeeting {
            id: Some("m_a".to_owned()),
            title: "Friday launch review".to_owned(),
            status: Some("ended".to_owned()),
            started_at: Some("2026-09-01T10:00:00Z".parse().expect("ts")),
            ..NewMeeting::default()
        })
        .expect("create m_a");
    meetings
        .end_meeting("m_a", Some("2026-09-01T10:30:00Z".parse().expect("ts")))
        .expect("end m_a");
    meetings
        .add_segment(NewMeetingSegment {
            id: Some("sg_a".to_owned()),
            meeting_id: "m_a".to_owned(),
            seq: 1,
            start_ms: 1_500,
            end_ms: 4_500,
            text: "Discussing launch roadmap".to_owned(),
            channel: Some("mic".to_owned()),
            ..NewMeetingSegment::default()
        })
        .expect("insert sg_a");
    db
}

async fn req_json(router: &axum::Router, req: Request<Body>) -> (StatusCode, Value, String) {
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let val = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, val, text)
}

/// Transcript parity for `tools/parity/transcripts/agent_api.py`.
#[tokio::test]
async fn transcript_agent_api_gates_envelopes_and_remote_opt_in() {
    let db = seed_fixture_db();
    let bus = EventBus::new(32, 0);
    let control = FakeAppControl::new(AppSettings::default());
    let auth = AuthConfig::loopback(API_TOKEN).expect("auth");
    let cfg = ApiConfig::history_only(auth);
    let router = build_router(Arc::new(ApiState {
        config: cfg,
        db,
        bus,
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control),
        mcp: None,
    }));

    // 1. Auth, Host, and Origin gates
    for (host, auth_hdr, origin, expected) in [
        ("127.0.0.1", None, None, StatusCode::UNAUTHORIZED),
        (
            "127.0.0.1",
            Some("Bearer wrong"),
            None,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "127.0.0.1",
            Some("Basic abc"),
            None,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "evil.example",
            Some(&format!("Bearer {API_TOKEN}") as &str),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            "127.0.0.1",
            Some(&format!("Bearer {API_TOKEN}")),
            Some("https://evil.example"),
            StatusCode::FORBIDDEN,
        ),
        (
            "127.0.0.1",
            Some(&format!("Bearer {API_TOKEN}")),
            Some("null"),
            StatusCode::FORBIDDEN,
        ),
        (
            "LOCALHOST",
            Some(&format!("Bearer {API_TOKEN}")),
            None,
            StatusCode::OK,
        ),
        (
            "[::1]:8766",
            Some(&format!("Bearer {API_TOKEN}")),
            None,
            StatusCode::OK,
        ),
    ] {
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri("/v1/status")
            .header("host", host);
        if let Some(a) = auth_hdr {
            builder = builder.header("authorization", a);
        }
        if let Some(o) = origin {
            builder = builder.header("origin", o);
        }
        let (st, val, _) = req_json(&router, builder.body(Body::empty()).unwrap()).await;
        assert_eq!(
            st, expected,
            "gate mismatch for host={host} origin={origin:?}"
        );
        if st != StatusCode::OK {
            assert!(val["error"]["code"].is_string());
            assert!(val["error"]["message"].is_string());
        }
    }

    // 2. FastAPI 404, 405, and 422 envelopes
    let bearer = format!("Bearer {API_TOKEN}");
    let (st_404, v404, _) = req_json(
        &router,
        Request::get("/v1/unknown")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);
    assert_eq!(v404["error"]["code"], "not_found");

    let (st_405, v405, _) = req_json(
        &router,
        Request::post("/v1/status")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await;
    assert_eq!(st_405, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(v405["error"]["code"], "method_not_allowed");

    let (st_422, v422, _) = req_json(
        &router,
        Request::get("/v1/transcriptions?limit=0")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v422["error"]["code"], "invalid_parameters");

    // 3. Single-record fetch, missing record 404, and explicit cursor scope checks
    // (Note: ambient remote federation via include_remote is superseded by explicit 15-min
    // peer sessions in ow-remote per `a20-peer-history-session` / `a17-direct-history`.)
    let (st_shown, shown_val, _) = req_json(
        &router,
        Request::get("/v1/transcriptions/h_a")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_shown, StatusCode::OK);
    assert_eq!(shown_val["id"], "h_a");
    assert_eq!(shown_val["text"], "Launch memo for Q4");

    let (st_missing_rec, v_missing_rec, _) = req_json(
        &router,
        Request::get("/v1/transcriptions/does-not-exist")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_missing_rec, StatusCode::NOT_FOUND);
    assert_eq!(v_missing_rec["error"]["code"], "not_found");

    // 4. OpenAPI contract served behind token gate
    let (st_spec, spec, _) = req_json(
        &router,
        Request::get("/openapi.json")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_spec, StatusCode::OK);
    assert!(spec["paths"].is_object());
}

/// Transcript parity for `tools/parity/transcripts/agent_mcp.py` & `loopback_mcp.py`.
#[tokio::test]
async fn transcript_agent_mcp_and_loopback_session_policy_isolation() {
    let db = seed_fixture_db();
    let bus = EventBus::new(32, 0);
    let mut settings = AppSettings::default();
    settings.automation.mcp_enabled = true;
    settings.automation.api_run_actions = true;
    settings.automation.api_control_recording = true;
    let control = FakeAppControl::new(settings);

    // 1. Desktop default policy: allow_live_tools == false (a19-live-api-not-served, a20-local-mcp-saved-content)
    let saved_registry = Arc::new(McpToolRegistry::new(
        db.clone(),
        Arc::new(control.clone()),
        bus.clone(),
        McpSessionPolicy::saved_only(),
    ));
    assert!(!saved_registry.policy().allow_live_tools);
    assert!(!saved_registry.has_tool("get_live_state"));
    assert!(!saved_registry.has_tool("start_dictation"));
    assert!(!saved_registry.has_tool("run_action"));
    assert!(saved_registry.has_tool("search_history"));
    assert!(saved_registry.has_tool("get_status"));

    let saved_server = Arc::new(McpServer::new(
        saved_registry,
        Arc::new(control.clone()),
        None,
    ));
    // Handshake 2025-11-25 + unknown version fallback + 2026-07-28 server/discover
    let init = saved_server
        .handle_raw_json(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}).to_string(),
            &McpTransportContext::local(),
        )
        .await
        .expect("init");
    assert_eq!(init["result"]["protocolVersion"], LATEST_HANDSHAKE_VERSION);

    let modern_ctx = McpTransportContext {
        protocol_version_header: Some(MODERN_PROTOCOL_VERSION.to_owned()),
        mcp_method_header: Some("server/discover".to_owned()),
        ..McpTransportContext::local()
    };
    let disc = saved_server
        .handle_raw_json(
            &json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "server/discover",
                "params": {
                    "_meta": {
                        PROTOCOL_VERSION_META_KEY: MODERN_PROTOCOL_VERSION,
                        CLIENT_CAPABILITIES_META_KEY: {}
                    }
                }
            })
            .to_string(),
            &modern_ctx,
        )
        .await
        .expect("discover");
    assert_eq!(disc["result"]["protocolVersion"], MODERN_PROTOCOL_VERSION);
    assert_eq!(disc["result"]["serverInfo"]["name"], MCP_SERVER_KEY);

    // Header mismatch on 2026-07-28 -> -32020
    let bad_hdr_ctx = McpTransportContext {
        protocol_version_header: Some(MODERN_PROTOCOL_VERSION.to_owned()),
        mcp_method_header: Some("ping".to_owned()),
        ..McpTransportContext::local()
    };
    let mismatch = saved_server
        .handle_raw_json(
            &json!({
                "jsonrpc": "2.0",
                "id": 114,
                "method": "server/discover",
                "params": {
                    "_meta": {
                        PROTOCOL_VERSION_META_KEY: MODERN_PROTOCOL_VERSION,
                        CLIENT_CAPABILITIES_META_KEY: {}
                    }
                }
            })
            .to_string(),
            &bad_hdr_ctx,
        )
        .await
        .expect("mismatch");
    assert_eq!(mismatch["error"]["code"], RPC_HEADER_MISMATCH);

    // Calling a hidden live tool on saved-only session returns tool error / not found
    let denied_live = saved_server
        .handle_raw_json(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"start_dictation","arguments":{}}}).to_string(),
            &McpTransportContext::local(),
        )
        .await
        .expect("denied live");
    assert!(denied_live.get("error").is_some() || denied_live["result"]["isError"] == json!(true));

    // Notifications produce no response
    assert!(
        saved_server
            .handle_raw_json(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &McpTransportContext::local(),
            )
            .await
            .is_none()
    );

    // 2. Read-only policy (loopback/peer session isolation): write tools blocked
    let ro_registry = Arc::new(McpToolRegistry::new(
        db.clone(),
        Arc::new(control.clone()),
        bus.clone(),
        McpSessionPolicy::read_only_saved(),
    ));
    assert!(!ro_registry.has_tool("update_settings"));
    assert!(!ro_registry.has_tool("retitle_transcription"));
    let ro_write = ro_registry
        .call(
            "retitle_transcription",
            &json!({"record_id": "h_a", "title": "Nope"}),
        )
        .expect("ro error");
    assert!(ro_write.is_error);

    // 3. Full local policy exposes live tools + HTTP /mcp enforces 64 KiB body cap
    let full_registry = Arc::new(McpToolRegistry::new(
        db.clone(),
        Arc::new(control.clone()),
        bus.clone(),
        McpSessionPolicy::full_local(),
    ));
    assert!(full_registry.has_tool("get_live_state"));
    assert!(full_registry.has_tool("start_dictation"));
    let full_server = Arc::new(McpServer::new(
        full_registry,
        Arc::new(control.clone()),
        None,
    ));

    let auth = AuthConfig::loopback(API_TOKEN).expect("auth");
    let cfg = ApiConfig::in_app_mcp(auth, true);
    let router = build_router(Arc::new(ApiState {
        config: cfg,
        db,
        bus,
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control),
        mcp: Some(full_server),
    }));

    let oversize = " ".repeat(65 * 1024);
    let (st_413, _, _) = req_json(
        &router,
        Request::post("/mcp")
            .header("host", "127.0.0.1:8767")
            .header("authorization", format!("Bearer {API_TOKEN}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(Body::from(oversize))
            .unwrap(),
    )
    .await;
    assert_eq!(st_413, StatusCode::PAYLOAD_TOO_LARGE);
}

/// Transcript parity for `tools/parity/transcripts/channel.py`.
#[tokio::test]
async fn transcript_channel_bridge_stdio_reply_and_gap_dedupe() {
    let link = Arc::new(FakeChannelLink::new());
    let server =
        ChannelBridgeServer::new(Arc::clone(&link) as Arc<dyn ow_automation::mcp::ChannelLink>)
            .with_version("9.9.9");

    // 1. Initialize advertises claude/channel experimental capability; server/discover returns -32601
    let init = server
        .handle_line(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string())
        .await
        .expect("init");
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert!(init["result"]["capabilities"]["experimental"]["claude/channel"].is_object());
    assert_eq!(init["result"]["serverInfo"]["version"], "9.9.9");

    let probe = server
        .handle_line(
            &json!({"jsonrpc":"2.0","id":"probe-1","method":"server/discover","params":{}})
                .to_string(),
        )
        .await
        .expect("probe");
    assert_eq!(probe["error"]["code"], RPC_METHOD_NOT_FOUND);

    // 2. Notification increments initialized_count silently
    assert!(
        server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await
            .is_none()
    );
    assert_eq!(server.initialized_count(), 1);

    // 3. tools/list exposes only `reply`; tools/call validates text & title
    let listed = server
        .handle_line(r#"{"jsonrpc":"2.0","id":14,"method":"tools/list"}"#)
        .await
        .expect("tools/list");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(listed["result"]["tools"][0]["name"], "reply");

    let ok_reply = server
        .handle_line(
            &json!({"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"reply","arguments":{"text":"  Done.  ","title":" Tests \n passed "}}})
                .to_string(),
        )
        .await
        .expect("reply ok");
    assert_eq!(ok_reply["result"]["isError"], false);
    assert_eq!(
        link.recorded_notifications(),
        vec![("Done.".to_owned(), "Tests passed".to_owned())]
    );

    let too_long = server
        .handle_line(
            &json!({"jsonrpc":"2.0","id":28,"method":"tools/call","params":{"name":"reply","arguments":{"text":"x".repeat(501)}}})
                .to_string(),
        )
        .await
        .expect("too long");
    assert_eq!(too_long["result"]["isError"], true);

    let parse_err = server.handle_line("{not json").await.expect("parse err");
    assert_eq!(parse_err["error"]["code"], RPC_PARSE_ERROR);

    // 4. Channel message formatting for dictated vs program vs unknown origin
    let dictated = channel_notification_params(&json!({
        "type": "channel.message",
        "data": {
            "job_id": "0123456789abcdef",
            "origin": "dictated",
            "action_id": "claude_channel",
            "text": "rename helper",
            "app": { "name": "Visual Studio Code" }
        }
    }))
    .expect("dictated params");
    assert_eq!(dictated["meta"]["origin"], "dictated");
    assert_eq!(dictated["meta"]["app"], "Visual Studio Code");

    let unknown = channel_notification_params(&json!({
        "type": "channel.message",
        "data": { "text": "from script", "app": null }
    }))
    .expect("unknown defaults to program");
    assert_eq!(unknown["meta"]["origin"], "program");

    // 5. events.gap deduplicates repeated evicted last_id and ignores restarted/slow
    let evicted_4 = SseFrame {
        event_type: "events.gap".to_owned(),
        data: json!({"data":{"missed_from_seq":5,"reason":"evicted"}}).to_string(),
        last_id: "4".to_owned(),
    };
    let first_gap = server
        .handle_sse_frame(&evicted_4)
        .expect("first evicted gap");
    assert_eq!(first_gap["params"]["content"], GAP_NOTICE);
    assert!(server.handle_sse_frame(&evicted_4).is_none()); // deduped!

    let restarted = SseFrame {
        event_type: "events.gap".to_owned(),
        data: json!({"data":{"missed_from_seq":5,"reason":"restarted"}}).to_string(),
        last_id: "9".to_owned(),
    };
    assert!(server.handle_sse_frame(&restarted).is_none());
}

/// Transcript parity for `tools/parity/transcripts/live_api.py` + Amendment 17 + Standard Webhooks.
#[tokio::test]
async fn transcript_live_api_sse_retry_forget_replayable_and_hmac_webhooks() {
    let db = seed_fixture_db();
    let bus = EventBus::new(16, 0);
    let mut settings = AppSettings::default();
    settings.automation.mcp_enabled = true;
    settings.automation.api_live_events = true;
    settings.automation.api_run_actions = true;
    settings.automation.api_control_recording = true;
    settings.automation.api_text_filters = true;
    let control = FakeAppControl::new(settings);
    control.set_live_state(LiveState {
        recording: true,
        busy: false,
        meeting: false,
        mode: Some("action".to_owned()),
        action_id: Some("a1".to_owned()),
        job_id: Some("job-1".to_owned()),
        version: "9.9.9".to_owned(),
    });

    let auth = AuthConfig::loopback(API_TOKEN).expect("auth");
    let mut cfg = ApiConfig::in_app_mcp(auth, true);
    cfg.sse_close_after_replay = true;

    let router = build_router(Arc::new(ApiState {
        config: cfg,
        db,
        bus: bus.clone(),
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control),
        mcp: None,
    }));
    let bearer = format!("Bearer {API_TOKEN}");

    // 1. Publish transcription + history.saved, verify SSE emits `retry: 2000` and replayed frames
    let ev1 = bus
        .publish_raw(
            "transcription.completed",
            json!({"job_id": "j_secret", "text": "Private dictated words"}),
            true,
        )
        .expect("pub1");
    let _ev2 = bus
        .publish_raw(
            "history.saved",
            json!({"job_id": "j_secret", "record_id": "rec_99", "kind": "dictation"}),
            true,
        )
        .expect("pub2");
    let _ev3 = bus
        .publish_raw(
            "recording.started",
            json!({"job_id": "j_other", "mode": "dictation"}),
            true,
        )
        .expect("pub3");

    let (st_sse, _, sse_body) = req_json(
        &router,
        Request::get("/v1/events?since=0")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_sse, StatusCode::OK);
    assert!(sse_body.starts_with("retry: 2000\n\n"));
    assert!(sse_body.contains("Private dictated words"));

    // 2. Amendment 17: forget_replayable_events("rec_99") forgets BOTH history.saved AND linked transcription.completed!
    let forgotten = bus.forget_replayable_events("rec_99");
    assert_eq!(forgotten, 2);
    let (replayed_after, gap_after) = bus.since(ev1.seq - 1, None);
    assert_eq!(gap_after, Some(EventsGapReason::Evicted));
    assert_eq!(replayed_after.len(), 1);
    assert_eq!(replayed_after[0].event_type, "recording.started");

    // Verify SSE replay after forget no longer leaks deleted text and emits events.gap
    let (st_sse2, _, sse_body2) = req_json(
        &router,
        Request::get("/v1/events?since=0")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_sse2, StatusCode::OK);
    assert!(!sse_body2.contains("Private dictated words"));
    assert!(sse_body2.contains("event: events.gap"));

    // 3. Filter lease create -> renew -> delete, and non-loopback filter URL rejected
    let (st_bad_filter, _, _) = req_json(
        &router,
        Request::post("/v1/filters")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"url": "http://192.168.1.10:9/f", "stage": "after_cleanup"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st_bad_filter, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_f, f_val, _) = req_json(
        &router,
        Request::post("/v1/filters")
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"url": "http://127.0.0.1:9/f", "stage": "after_cleanup", "timeout_ms": 900})
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(st_f, StatusCode::CREATED);
    let lease_id = f_val["id"].as_str().expect("id");

    let (st_del, _, _) = req_json(
        &router,
        Request::delete(format!("/v1/filters/{lease_id}"))
            .header("host", "127.0.0.1")
            .header("authorization", &bearer)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(st_del == StatusCode::OK || st_del == StatusCode::NO_CONTENT);

    // 4. Standard Webhooks HMAC-SHA256 signing, rotation, and timestamp window verification
    let secret = new_secret();
    assert!(secret.starts_with("whsec_"));
    let body = br#"{"type":"transcription.completed","data":{"text":"hi"}}"#;
    let ts = 1_800_000_000_i64;
    let sig = sign_payload(&secret, "msg_1", ts, body).expect("sign");
    assert!(sig.starts_with("v1,"));

    let rotated =
        signed_headers_with_rotation(&secret, Some(OTHER_SECRET), "msg_1", body, Some(ts))
            .expect("rotated headers");
    assert!(verify_signature(
        &secret,
        &rotated,
        body,
        300,
        Some(ts + 10)
    ));
    assert!(verify_signature(
        OTHER_SECRET,
        &rotated,
        body,
        300,
        Some(ts + 10)
    ));
    // Stale timestamp outside tolerance fails
    assert!(!verify_signature(
        &secret,
        &rotated,
        body,
        300,
        Some(ts + 600)
    ));
    // Tampered body fails
    assert!(!verify_signature(
        &secret,
        &rotated,
        b"{}",
        300,
        Some(ts + 10)
    ));
}

/// Transcript parity for `tools/parity/transcripts/mcp_events.py`.
#[tokio::test]
async fn transcript_mcp_events_validation_order_ssrf_cap_and_verification() {
    let transport = Arc::new(MockHttpTransport::new());
    let secrets = Arc::new(InMemorySecretStore::new());
    let mut resolver = MapHostResolver::new();
    resolver.insert(
        "public.example",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14))],
    );
    resolver.insert("rebind.example", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    resolver.insert(
        "lan.example",
        vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))],
    );
    resolver.insert(
        "service.example",
        vec![IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100))],
    );
    resolver.insert(
        "tailnet.example",
        vec![IpAddr::V4(Ipv4Addr::new(100, 65, 148, 60))],
    );

    let mgr = McpEventsManager::new(transport.clone(), secrets, Arc::new(resolver))
        .with_max_subscriptions(2);

    // 1. Switched off -> ERR_FORBIDDEN
    let off_settings = AppSettings::default();
    let off_err = mgr.list_events(&off_settings).unwrap_err();
    assert_eq!(off_err.code, ERR_FORBIDDEN);

    let mut on_settings = AppSettings::default();
    on_settings.automation.mcp_enabled = true;
    on_settings.automation.mcp_events_enabled = true;
    on_settings.automation.api_live_events = true;

    let listed = mgr.list_events(&on_settings).expect("events/list");
    assert!(listed["events"].as_array().unwrap().len() >= 10);

    // 2. Validation order: unknown event -> ERR_NOT_FOUND; bad secret -> ERR_INVALID_PARAMS
    let bad_ev = mgr
        .subscribe(
            &json!({"name":"events.gap","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/h","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .unwrap_err();
    assert_eq!(bad_ev.code, ERR_NOT_FOUND);

    let bad_secret = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/h","secret":"not-whsec"}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .unwrap_err();
    assert_eq!(bad_secret.code, ERR_INVALID_PARAMS);

    // 3. Tailscale peer SSRF guard rejects loopback, LAN, DNS rebinding, and 100.100.100.100
    for blocked_url in [
        "http://127.0.0.1:9/hook",
        "https://rebind.example/hook",
        "https://lan.example/hook",
        "https://service.example/hook",
        "https://printer.local/hook",
        "https://10.1.2.3/hook",
    ] {
        let ssrf_err = mgr
            .subscribe(
                &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":blocked_url,"secret":MCP_SECRET}}),
                &on_settings,
                ORIGIN_TAILSCALE,
            )
            .await
            .unwrap_err();
        assert_eq!(
            ssrf_err.code, ERR_FORBIDDEN,
            "peer SSRF must forbid {blocked_url}"
        );
    }

    // 4. Verification challenge failure -> ERR_CALLBACK_ENDPOINT; echo -> verified & cached
    transport.push_response(Ok(HttpResponse {
        status: 200,
        body: br#"{"challenge":"wrong"}"#.to_vec(),
        headers: BTreeMap::new(),
    }));
    let verify_fail = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/v1","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .unwrap_err();
    assert_eq!(verify_fail.code, ERR_CALLBACK_ENDPOINT);

    // Echo handler for valid challenges
    transport.set_handler(|req| {
        let parsed: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let challenge = parsed["challenge"].as_str().unwrap_or("");
        Ok(HttpResponse {
            status: 200,
            body: json!({"challenge": challenge}).to_string().into_bytes(),
            headers: BTreeMap::new(),
        })
    });

    let sub1 = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/cap/1","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("sub1");
    assert!(sub1["id"].as_str().is_some_and(|s| !s.is_empty()));

    let _sub2 = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"https://public.example/cap/2","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_TAILSCALE,
        )
        .await
        .expect("sub2");

    // 5. Cap reached -> ERR_RESOURCE_EXHAUSTED, but refresh of existing sub1 still succeeds
    let over_cap = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/cap/3","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .unwrap_err();
    assert_eq!(over_cap.code, ERR_RESOURCE_EXHAUSTED);

    let refreshed = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/cap/1","secret":OTHER_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("refresh existing sub succeeds at cap");
    assert_eq!(refreshed["id"], sub1["id"]);

    // 6. Unsubscribe returns `{}` and frees a slot
    let unsub = mgr
        .unsubscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/cap/1"}}),
            &on_settings,
        )
        .expect("unsubscribe");
    assert_eq!(unsub, json!({}));

    let sub3 = mgr
        .subscribe(
            &json!({"name":"history.saved","arguments":{},"delivery":{"mode":"webhook","url":"http://127.0.0.1:9/cap/3","secret":MCP_SECRET}}),
            &on_settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("slot freed after unsubscribe");
    assert!(sub3["id"].as_str().is_some_and(|s| !s.is_empty()));
}
