use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ow_automation::actions::{Action, ActionKind, ActionShaping};
use ow_automation::api::{
    ApiConfig, ApiState, AuthConfig, CHANNEL_CLIENT_NAME, CLIENT_HEADER, FakeAppControl, LiveState,
    RecordedControlCall, build_router,
};
use ow_automation::hooks::{EventBus, FilterLeaseRegistry, LABEL_CLAUDE_CHANNEL};
use ow_core::AppSettings;
use ow_db::{
    Database, HistoryRepository, MeetingsRepository, NewHistoryEntry, NewMeeting,
    NewMeetingInsight, NewMeetingSegment, StatRecordInput, StatsRepository,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const TEST_TOKEN: &str = "openwhisper_test_token_0123456789abcdef0123456789";

fn make_state(enable_live: bool, close_sse_after_replay: bool) -> (Arc<ApiState>, FakeAppControl) {
    let db = Database::in_memory().expect("in-memory db");
    let mut settings = AppSettings::default();
    settings.automation.api_live_events = true;
    settings.automation.api_run_actions = true;
    settings.automation.api_control_recording = true;
    settings.automation.api_text_filters = true;
    settings.automation.actions = vec![
        serde_json::to_value(Action {
            id: "act-1".to_owned(),
            name: "Copy Only".to_owned(),
            kind: ActionKind::CopyOnly,
            params: BTreeMap::new(),
            hotkey: String::new(),
            shaping: ActionShaping::Raw,
            spoken_names: vec!["copy".to_owned()],
            description: "Copies text".to_owned(),
            enabled: true,
        })
        .unwrap(),
    ];

    let control = FakeAppControl::new(settings);
    let auth = AuthConfig::loopback(TEST_TOKEN).expect("valid token");
    let mut cfg = ApiConfig::in_app_mcp(auth, enable_live);
    cfg.enable_mcp = false;
    cfg.sse_ping_interval = Duration::from_millis(30);
    cfg.sse_close_after_replay = close_sse_after_replay;

    let state = Arc::new(ApiState {
        config: cfg,
        db,
        bus: EventBus::new(32, 0),
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control.clone()),
        mcp: None,
    });
    (state, control)
}

async fn send_req(
    router: axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    let mut has_host = false;
    let mut has_auth = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        if k.eq_ignore_ascii_case("authorization") {
            has_auth = true;
        }
        builder = builder.header(*k, *v);
    }
    if !has_host {
        builder = builder.header("host", "127.0.0.1:8767");
    }
    if !has_auth {
        builder = builder.header("authorization", format!("Bearer {TEST_TOKEN}"));
    }

    let req_body = match body {
        Some(val) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&val).unwrap())
        }
        None => Body::empty(),
    };
    let resp = router
        .oneshot(builder.body(req_body).unwrap())
        .await
        .expect("oneshot");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, resp_headers, bytes.to_vec())
}

#[tokio::test]
async fn rest_and_mcp_return_the_same_public_saved_meeting_snapshot() {
    use ow_automation::mcp::{McpSessionPolicy, McpToolRegistry};

    let (state, _) = make_state(false, true);
    let repo = MeetingsRepository::new(state.db.clone());
    let registry = McpToolRegistry::new(
        state.db.clone(),
        state.control.clone(),
        state.bus.clone(),
        McpSessionPolicy::full_local(),
    );
    let router = build_router(state);
    let person = json!({"id":"p1","display_name":"Dani","suggested_name":"private"});
    for (index, participants) in [json!({"p1":person}), json!([person])]
        .into_iter()
        .enumerate()
    {
        let m = repo.create(NewMeeting {
            title: "Roadmap".into(),
            state_json: Some(json!({
                "seq": 19, "rolling_summary":"Approved", "rolling_summary_evidence":["s1"],
                "participants":participants,
                "cards": {
                    "action_items":[
                        {"id":"a1","pinned":true,"evidence":["s2"],"text":"Publish",
                         "data":{"deadline":" next Thursday ","due_date":"tomorrow",
                                 "owner_participant_id":"p1","debug":"private"}},
                        {"id":"a2","status":"removed","text":"private"}
                    ],
                    "agent_scratch":[{"id":"a3","text":"private"}]
                },
                "questions":[
                    {"id":"q1","status":"resolved","answer_text":"Go","resolved_by":"private"},
                    {"id":"q2","status":"dismissed","answer":"private"}
                ],
                "custom_reports":[{"id":"r1","title":"Plan","markdown":"Ship","sources":["private"]}]
            }).to_string()),
            ..Default::default()
        }).unwrap();
        let reference = format!("M-{:03}", index + 1);
        let (status, _, body) = send_req(
            router.clone(),
            Method::GET,
            &format!("/v1/meetings/{reference}/insights"),
            &[],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let doc: Value = serde_json::from_slice(&body).unwrap();
        let call = registry
            .call("get_meeting_insights", &json!({"meeting_id":m.id}))
            .unwrap()
            .structured
            .unwrap();
        assert_eq!(doc, call);
        assert_eq!(doc["ref"], reference);
        assert_eq!(doc["snapshot_available"], true);
        assert_eq!(doc["state_seq"], 19);
        assert_eq!(doc["rolling_summary"], "Approved");
        assert_eq!(doc["rolling_summary_evidence"], json!(["s1"]));
        assert_eq!(doc["participants"][0]["display_name"], "Dani");
        assert_eq!(doc["cards"].as_array().unwrap().len(), 1);
        assert_eq!(doc["cards"][0]["data"]["due_date"], "next Thursday");
        assert_eq!(doc["cards"][0]["data"]["owner_participant_id"], "p1");
        assert!(doc["cards"][0]["data"].get("deadline").is_none());
        assert_eq!(doc["questions"].as_array().unwrap().len(), 1);
        assert_eq!(doc["questions"][0]["answer"], "Go");
        assert_eq!(doc["custom_reports"][0]["markdown"], "Ship");
        assert!(!doc.to_string().contains("private"));
    }
    repo.create(NewMeeting {
        title: "Damaged".into(),
        state_json: Some(r#"{"cards":{"key_points":[{}]}}"#.into()),
        ..Default::default()
    })
    .unwrap();
    let (status, _, body) = send_req(
        router,
        Method::GET,
        "/v1/meetings/M-003/insights",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let doc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(doc["error"]["code"], "snapshot_unavailable");
}

#[tokio::test]
async fn desktop_routes_are_local_live_only_and_use_their_own_permissions() {
    let (state, control) = make_state(true, true);
    let router = build_router(state);
    let (saved, _) = make_state(false, true);
    let saved = build_router(saved);
    let spec = |r| async move {
        let (_, _, body) = send_req(r, Method::GET, "/openapi.json", &[], None).await;
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let live = spec(router.clone()).await;
    let history = spec(saved.clone()).await;
    let mut count = 0;
    for (path, methods) in live["paths"].as_object().unwrap() {
        let meeting_route = path.starts_with("/v1/meetings/") && !path.contains("{meeting_id}");
        if !meeting_route && !path.starts_with("/v1/walkthroughs") && path != "/v1/window" {
            continue;
        }
        count += 1;
        let post = methods.get("post").is_some();
        let op = &methods[if post { "post" } else { "get" }]["operationId"];
        let tool = ow_automation::mcp::app_tools::find_app_tool(op.as_str().unwrap()).unwrap();
        assert_eq!(tool.is_write(), post, "{path}");
        assert!(history["paths"].get(path).is_none(), "{path}");
        let uri = path.replace("{ref}", "W-001");
        let method = if post { Method::POST } else { Method::GET };
        let (status, _, _) = send_req(
            router.clone(),
            method.clone(),
            &uri,
            &[("authorization", "")],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        let (status, _, body) = send_req(router.clone(), method.clone(), &uri, &[], None).await;
        // Only the three read-only meeting queries reach the fake desktop, which
        // has no meeting runtime. Every other route needs its own permission.
        let read = !post && path.starts_with("/v1/meetings/");
        assert_eq!(
            status,
            if read {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::FORBIDDEN
            },
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        let (status, _, _) = send_req(saved.clone(), method, &uri, &[], None).await;
        assert!(
            matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "{path}"
        );
    }
    assert_eq!(count, 26);
    control.mutate_settings(|s| s.automation.api_control_meetings = true);
    for (method, uri, body) in [
        (
            Method::GET,
            "/v1/meetings/intelligence/context?limit=301",
            None,
        ),
        (
            Method::GET,
            "/v1/meetings/intelligence/context?after_start_s=NaN",
            None,
        ),
        (
            Method::POST,
            "/v1/meetings/start",
            Some(json!({"web_ui":"true"})),
        ),
        (
            Method::POST,
            "/v1/meetings/live/undo",
            Some(json!({"event_seq":0})),
        ),
    ] {
        let (status, _, _) = send_req(router.clone(), method, uri, &[], body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
    let (status, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/meetings/start",
        &[],
        Some(json!({"title": "x".repeat(16*1024)})),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, _, _) = send_req(
        router,
        Method::POST,
        "/v1/meetings/intelligence/patch",
        &[],
        Some(json!({"ops": [{}]})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn auth_host_origin_and_security_headers() {
    let (state, _) = make_state(true, true);
    let router = build_router(state);

    // 1. Missing Bearer token -> 401 with WWW-Authenticate: Bearer and FastAPI error envelope.
    let (status, headers, body) = send_req(
        router.clone(),
        Method::GET,
        "/v1/health",
        &[("authorization", "")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
    let json_err: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json_err["error"]["code"], "unauthorized");

    // 2. Wrong token -> 401.
    let (status, _, _) = send_req(
        router.clone(),
        Method::GET,
        "/v1/health",
        &[("authorization", "Bearer wrong_token_value")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 3. Hostile Host header (DNS rebinding) -> 403.
    let (status, _, _) = send_req(
        router.clone(),
        Method::GET,
        "/v1/health",
        &[("host", "evil.attacker.com:8767")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4. Browser Origin header -> 403.
    let (status, _, _) = send_req(
        router.clone(),
        Method::GET,
        "/v1/health",
        &[("origin", "https://evil.example")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 5. Authorized loopback request -> 200 with no-store & nosniff headers.
    let (status, headers, body) =
        send_req(router.clone(), Method::GET, "/v1/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["status"], "ok");
    assert!(health["version"].as_str().is_some_and(|v| !v.is_empty()));

    // 6. FastAPI-compatible 404 & 405 envelopes.
    let (status_404, _, body_404) =
        send_req(router.clone(), Method::GET, "/v1/does-not-exist", &[], None).await;
    assert_eq!(status_404, StatusCode::NOT_FOUND);
    let err_404: Value = serde_json::from_slice(&body_404).unwrap();
    assert_eq!(err_404["error"]["code"], "not_found");

    let (status_405, headers_405, body_405) =
        send_req(router, Method::POST, "/v1/health", &[], None).await;
    assert_eq!(status_405, StatusCode::METHOD_NOT_ALLOWED);
    assert!(headers_405.contains_key("allow"));
    let err_405: Value = serde_json::from_slice(&body_405).unwrap();
    assert_eq!(err_405["error"]["code"], "method_not_allowed");
}

#[tokio::test]
async fn history_rest_endpoints_pagination_meetings_search_and_stats() {
    let (state, _) = make_state(true, true);

    // Seed history, meetings, segments, insights, and stats.
    let hist = HistoryRepository::new(state.db.clone());
    let e1 = hist
        .insert(NewHistoryEntry {
            raw_text: "First RustyWhisper dictation about Rust architecture".to_owned(),
            title: Some("Rust Notes".to_owned()),
            model: Some("parakeet".to_owned()),
            tags: vec!["rust".to_owned()],
            ..Default::default()
        })
        .expect("insert e1");
    let _e2 = hist
        .insert(NewHistoryEntry {
            raw_text: "Second dictation about grocery shopping".to_owned(),
            title: Some("Groceries".to_owned()),
            model: Some("parakeet".to_owned()),
            tags: vec!["personal".to_owned()],
            ..Default::default()
        })
        .expect("insert e2");

    let meetings = MeetingsRepository::new(state.db.clone());
    let m1 = meetings
        .create(NewMeeting {
            title: "Architecture Sync".to_owned(),
            notes: "Discussed RustyWhisper Rust port".to_owned(),
            ..Default::default()
        })
        .expect("create meeting");
    let seg1 = meetings
        .add_segment(NewMeetingSegment {
            meeting_id: m1.id.clone(),
            speaker_label: Some("Alice".to_owned()),
            text: "We should keep ow-automation strictly layered on ow-core and ow-db.".to_owned(),
            start_ms: 0,
            end_ms: 4500,
            ..Default::default()
        })
        .expect("add segment");
    let _ins1 = meetings
        .add_insight(NewMeetingInsight {
            meeting_id: m1.id.clone(),
            kind: "decision".to_owned(),
            title: "Crate Layering".to_owned(),
            content: "Strictly layer ow-automation on ow-core and ow-db.".to_owned(),
            ..Default::default()
        })
        .expect("add insight");

    let stats_repo = StatsRepository::new(state.db.clone());
    stats_repo
        .record(StatRecordInput {
            word_count: 12,
            final_word_count: 12,
            duration_ms: 3000,
            ..Default::default()
        })
        .expect("record stats");

    let router = build_router(state);

    // /v1/transcriptions pagination with opaque cursor.
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        "/v1/transcriptions?limit=1",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page1: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page1["items"].as_array().unwrap().len(), 1);
    let cursor = page1["next_cursor"].as_str().expect("next_cursor");

    // Next page with cursor succeeds.
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        &format!("/v1/transcriptions?limit=1&cursor={cursor}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page2: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);

    // Scope mismatch (changing tag while reusing cursor) -> 400 invalid_cursor.
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        &format!("/v1/transcriptions?limit=1&tag=rust&cursor={cursor}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err["error"]["code"], "invalid_query");

    // GET /v1/transcriptions/{id}
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        &format!("/v1/transcriptions/{}", e1.id),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let got: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(got["title"], "Rust Notes");

    // GET /v1/meetings, /segments/{seg_id}, /insights
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        &format!("/v1/meetings/{}/segments/{}", m1.id, seg1.id),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let seg_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(seg_json["speaker"], "Alice");

    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        &format!("/v1/meetings/{}/insights", m1.id),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ins_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(ins_json["insights"].as_array().unwrap().len(), 1);

    // GET /v1/search across transcriptions and meetings.
    let (status, _, body) = send_req(
        router.clone(),
        Method::GET,
        "/v1/search?q=RustyWhisper&kind=all",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let search_json: Value = serde_json::from_slice(&body).unwrap();
    assert!(search_json["items"].as_array().unwrap().len() >= 2);

    // GET /v1/stats & /openapi.json
    let (status, _, body) = send_req(router.clone(), Method::GET, "/v1/stats", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let stats_json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats_json["totalWords"], 12);

    let (status, _, body) = send_req(router, Method::GET, "/openapi.json", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let spec: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(spec["info"]["title"], "RustyWhisper API");
}

#[tokio::test]
async fn live_api_controls_actions_filters_and_sse_replay_gap_heartbeat() {
    let (state, control) = make_state(true, true);
    control.set_live_state(LiveState {
        recording: true,
        busy: false,
        meeting: false,
        mode: Some("dictation".to_owned()),
        action_id: None,
        job_id: Some("job-live-1".to_owned()),
        version: "0.1.0".to_owned(),
    });
    let router = build_router(state.clone());

    // 1. /v1/live/state
    let (status, _, body) =
        send_req(router.clone(), Method::GET, "/v1/live/state", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let live: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(live["recording"], true);
    assert_eq!(live["job_id"], "job-live-1");

    // 2. /v1/actions & /v1/actions/{id}/run (permission gated).
    let (status, _, body) = send_req(router.clone(), Method::GET, "/v1/actions", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let acts: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(acts["actions"].as_array().unwrap().len(), 1);

    control.mutate_settings(|s| s.automation.api_run_actions = false);
    let (status, _, body) = send_req(
        router.clone(),
        Method::POST,
        "/v1/actions/act-1/run",
        &[],
        Some(json!({ "text": "hello" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let err: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err["error"]["code"], "permission_denied");

    control.mutate_settings(|s| s.automation.api_run_actions = true);
    let (status, _, body) = send_req(
        router.clone(),
        Method::POST,
        "/v1/actions/act-1/run",
        &[],
        Some(json!({ "text": "hello" })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let accepted: Value = serde_json::from_slice(&body).unwrap();
    assert!(accepted["job_id"].as_str().is_some());

    // 3. /v1/recording/start, /stop, /cancel & /v1/notify
    let (s1, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/recording/start",
        &[],
        Some(json!({})),
    )
    .await;
    let (s2, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/recording/stop",
        &[],
        None,
    )
    .await;
    let (s3, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/recording/cancel",
        &[],
        None,
    )
    .await;
    let (s4, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/notify",
        &[],
        Some(json!({ "text": "Done!", "title": "Claude" })),
    )
    .await;
    assert_eq!(s1, StatusCode::ACCEPTED);
    assert_eq!(s2, StatusCode::ACCEPTED);
    assert_eq!(s3, StatusCode::ACCEPTED);
    assert_eq!(s4, StatusCode::ACCEPTED);
    let calls = control.recorded_calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, RecordedControlCall::Notify { text, .. } if text == "Done!"))
    );

    // 4. /v1/filters lease lifecycle (create, renew, delete; non-loopback rejected with 422).
    let (bad_flt, _, _) = send_req(
        router.clone(),
        Method::POST,
        "/v1/filters",
        &[],
        Some(json!({ "url": "https://remote.example/filter", "stage": "after_cleanup" })),
    )
    .await;
    assert_eq!(bad_flt, StatusCode::UNPROCESSABLE_ENTITY);

    let (ok_flt, _, flt_body) = send_req(
        router.clone(),
        Method::POST,
        "/v1/filters",
        &[],
        Some(json!({ "url": "http://127.0.0.1:9911/filter", "stage": "after_cleanup" })),
    )
    .await;
    assert_eq!(ok_flt, StatusCode::CREATED);
    let lease_id = serde_json::from_slice::<Value>(&flt_body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (renew_status, _, _) = send_req(
        router.clone(),
        Method::POST,
        &format!("/v1/filters/{lease_id}/renew"),
        &[],
        None,
    )
    .await;
    assert_eq!(renew_status, StatusCode::OK);

    let (del_status, _, _) = send_req(
        router.clone(),
        Method::DELETE,
        &format!("/v1/filters/{lease_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);

    // 5. SSE /v1/events: retry: 2000, replay, forget_replayable_events -> events.gap, unknown ?types= -> 422.
    let (bad_types, _, _) = send_req(
        router.clone(),
        Method::GET,
        "/v1/events?types=not.a.real.event",
        &[],
        None,
    )
    .await;
    assert_eq!(bad_types, StatusCode::UNPROCESSABLE_ENTITY);

    state
        .bus
        .publish_raw(
            "history.saved",
            json!({ "record_id": "del-1", "text": "secret" }),
            true,
        )
        .unwrap();
    state
        .bus
        .publish_raw(
            "history.saved",
            json!({ "record_id": "keep-1", "text": "public" }),
            true,
        )
        .unwrap();
    assert_eq!(state.bus.forget_replayable_events("del-1"), 1);

    let (sse_status, sse_headers, sse_bytes) = send_req(
        router,
        Method::GET,
        "/v1/events",
        &[("last-event-id", "0"), (CLIENT_HEADER, CHANNEL_CLIENT_NAME)],
        None,
    )
    .await;
    assert_eq!(sse_status, StatusCode::OK);
    assert!(
        sse_headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .starts_with("text/event-stream")
    );
    let sse_text = String::from_utf8(sse_bytes).unwrap();
    assert!(sse_text.starts_with("retry: 2000\n\n"));
    assert!(sse_text.contains("event: events.gap\n"));
    assert!(sse_text.contains("event: history.saved\n"));
    assert!(sse_text.contains("keep-1"));
    assert!(!sse_text.contains("secret"));
    // Once the SSE response body finishes, the RAII subscriber count drops back to 0.
    assert_eq!(state.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)), 0);
}

#[tokio::test]
async fn sse_emits_ping_heartbeat_and_tracks_claude_channel_listener() {
    let (state, _) = make_state(true, false);
    let router = build_router(state.clone());

    let req = Request::builder()
        .method(Method::GET)
        .uri("/v1/events")
        .header("host", "127.0.0.1:8767")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .header(CLIENT_HEADER, CHANNEL_CLIENT_NAME)
        .body(Body::empty())
        .unwrap();

    let resp = router.oneshot(req).await.expect("sse response");
    assert_eq!(resp.status(), StatusCode::OK);
    // Subscriber is actively counted while stream is open.
    assert_eq!(state.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)), 1);

    let mut body = resp.into_body();
    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(frame))) =
            tokio::time::timeout(Duration::from_millis(200), body.frame()).await
            && let Some(data) = frame.data_ref()
        {
            collected.push_str(&String::from_utf8_lossy(data));
            if collected.contains(": ping\n\n") {
                break;
            }
        }
    }
    assert!(collected.contains("retry: 2000\n\n"));
    assert!(collected.contains(": ping\n\n"));
    drop(body);
    assert_eq!(state.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)), 0);
}

#[tokio::test]
async fn history_origin_applies_before_limits_and_to_details_search_and_peer_sessions() {
    use ow_automation::mcp::protocol::McpServer;
    use ow_automation::mcp::tools::{McpSessionPolicy, McpToolRegistry};
    let (state, _) = make_state(false, true);
    let hist = HistoryRepository::new(state.db.clone());
    let meetings = MeetingsRepository::new(state.db.clone());
    for (id, origin) in [
        ("first", None),
        ("second", None),
        ("remote", Some("desk")),
        ("another", Some("other")),
    ] {
        let metadata = origin.map(|v| json!({"origin_device_id":v}).to_string());
        hist.insert(NewHistoryEntry {
            id: Some(id.into()),
            raw_text: format!("Notebook {id}"),
            metadata_json: metadata.clone(),
            ..Default::default()
        })
        .unwrap();
        meetings
            .create(NewMeeting {
                id: Some(id.into()),
                title: format!("Notebook {id}"),
                metadata_json: metadata,
                ..Default::default()
            })
            .unwrap();
        meetings
            .add_segment(NewMeetingSegment {
                id: Some(format!("segment-{id}")),
                meeting_id: id.into(),
                text: format!("Notebook {id} transcript"),
                start_ms: 1000,
                end_ms: 4500,
                ..Default::default()
            })
            .unwrap();
    }
    // Python may write a new row after the database has been opened by Rust.
    // Such a row has only the native column, with no matching JSON field.
    state.db.with_conn(|conn| {
        conn.execute_batch("ALTER TABLE transcription_history ADD COLUMN origin_device_id TEXT;
            UPDATE transcription_history SET origin_device_id='desk', metadata_json=NULL WHERE id='remote';")?;
        Ok(())
    }).unwrap();

    let registry = |state: &ApiState, policy| {
        McpToolRegistry::new(
            state.db.clone(),
            state.control.clone(),
            state.bus.clone(),
            policy,
        )
    };
    let tools = registry(&state, McpSessionPolicy::full_local());
    let peer = Arc::new(registry(&state, McpSessionPolicy::read_only_saved()));
    let schema = tools
        .list_tools()
        .into_iter()
        .find(|t| t["name"] == "search_history")
        .unwrap();
    for flag in ["include_remote", "include_clients", "device_id"] {
        assert!(schema["inputSchema"]["properties"][flag].is_object());
    }
    for method in ["list_transcriptions", "list_meetings", "search_history"] {
        let local = tools
            .call(method, &json!({"q":"notebook","include_clients":true}))
            .unwrap();
        assert!(!local.is_error, "{method}: {}", local.text);
        assert!(
            local.text.contains("first")
                && !local.text.contains("remote")
                && !local.text.contains("another")
        );
        let scoped = tools
            .call(
                method,
                &json!({"q":"notebook","include_remote":true,"device_id":"desk"}),
            )
            .unwrap();
        assert!(
            !scoped.is_error && scoped.text.contains("remote"),
            "{method}: {}",
            scoped.text
        );
        assert!(!scoped.text.contains("another") && !scoped.text.contains("first"));
        assert!(
            peer.call(method, &json!({"q":"notebook","include_remote":true}))
                .unwrap()
                .is_error
        );
    }
    let page = tools
        .call("list_transcriptions", &json!({"limit":1}))
        .unwrap()
        .structured
        .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    for (method, mut args) in [
        ("get_transcription", json!({"record_id":"remote"})),
        ("get_meeting", json!({"meeting_id":"remote"})),
        ("get_record_annotation", json!({"record_id":"remote"})),
        ("list_meeting_segments", json!({"meeting_id":"remote"})),
        (
            "get_meeting_segment",
            json!({"meeting_id":"remote","segment_id":"segment-remote"}),
        ),
        ("get_meeting_insights", json!({"meeting_id":"remote"})),
    ] {
        assert!(tools.call(method, &args).unwrap().is_error, "{method}");
        args["include_remote"] = json!(true);
        args["device_id"] = json!("other");
        assert!(tools.call(method, &args).unwrap().is_error, "{method}");
        args["device_id"] = json!("desk");
        assert!(!tools.call(method, &args).unwrap().is_error, "{method}");
        assert!(peer.call(method, &args).unwrap().is_error, "{method}");
    }
    let segs = tools
        .call(
            "list_meeting_segments",
            &json!({"meeting_id":"first","start_s":1.1}),
        )
        .unwrap()
        .structured
        .unwrap();
    assert_eq!(segs["items"], json!([]));
    for bad in [
        json!({"device_id":"desk"}),
        json!({"include_remote":"true"}),
        json!({"include_clients":1}),
        json!({"include_remote":true,"device_id":"../desk"}),
    ] {
        assert!(tools.call("list_transcriptions", &bad).unwrap().is_error);
    }
    let router = build_router(state.clone());
    for path in [
        "transcriptions/remote",
        "meetings/remote",
        "meetings/remote/segments",
        "meetings/remote/segments/segment-remote",
        "meetings/remote/insights",
    ] {
        for (suffix, expected) in [
            ("", StatusCode::NOT_FOUND),
            (
                "?include_remote=true&device_id=other",
                StatusCode::NOT_FOUND,
            ),
            ("?include_remote=true&device_id=desk", StatusCode::OK),
        ] {
            let uri = format!("/v1/{path}{suffix}");
            let (status, _, _) = send_req(router.clone(), Method::GET, &uri, &[], None).await;
            assert_eq!(status, expected, "{uri}");
        }
    }
    for path in ["transcriptions", "meetings", "search"] {
        let uri = format!("/v1/{path}?q=notebook&limit=1");
        let (status, _, bytes) = send_req(router.clone(), Method::GET, &uri, &[], None).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["items"].as_array().unwrap().len(), 1);
        assert!(!value.to_string().contains("remote") && !value.to_string().contains("another"));
        let cursor = value["next_cursor"].as_str().unwrap();
        let mixed = format!("{uri}&include_remote=true&cursor={cursor}");
        assert_eq!(
            send_req(router.clone(), Method::GET, &mixed, &[], None)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    drop(router);
    let mut peer_state = Arc::try_unwrap(state).ok().unwrap();
    peer_state.config.enable_mcp = true;
    peer_state.mcp = Some(Arc::new(McpServer::new(
        peer,
        peer_state.control.clone(),
        None,
    )));
    let router = build_router(Arc::new(peer_state));
    let (status, _, _) = send_req(
        router,
        Method::GET,
        "/v1/transcriptions/remote?include_remote=true",
        &[],
        None,
    )
    .await;
    assert_ne!(status, StatusCode::OK);
}
