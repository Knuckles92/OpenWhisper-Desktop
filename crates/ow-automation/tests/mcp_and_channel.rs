use std::collections::BTreeMap;
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ow_automation::api::{
    ApiConfig, ApiState, AppControlPort, AuthConfig, FakeAppControl, build_router,
};
use ow_automation::hooks::{
    BusEvent, EventBus, FilterLeaseRegistry, HttpResponse, InMemorySecretStore, MockHttpTransport,
    new_secret, verify_signature,
};
use ow_automation::mcp::{
    CLIENT_CAPABILITIES_META_KEY, ChannelBridgeServer, ERR_FORBIDDEN, FakeChannelLink, GAP_NOTICE,
    LATEST_HANDSHAKE_VERSION, MCP_SERVER_KEY, MODERN_PROTOCOL_VERSION, MapHostResolver,
    McpEventsManager, McpServer, McpSessionPolicy, McpToolRegistry, McpTransportContext,
    ORIGIN_LOCAL, ORIGIN_TAILSCALE, PROTOCOL_VERSION_META_KEY, RPC_HEADER_MISMATCH,
    RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR, SseParser, agent_prompt, chatgpt_config,
    claude_channel_command, claude_channel_config, claude_command, client_config,
    curl_events_example, format_channel_tag,
};
use ow_core::AppSettings;
use ow_db::{
    Database, HistoryRepository, MeetingsRepository, NewHistoryEntry, NewMeeting,
    NewMeetingInsight, NewMeetingSegment,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const TEST_TOKEN: &str = "openwhisper_mcp_test_token_0123456789abcdef012345";

fn make_mcp_server(
    policy: McpSessionPolicy,
    with_events: bool,
) -> (
    Arc<McpServer>,
    Database,
    EventBus,
    FakeAppControl,
    Arc<MockHttpTransport>,
) {
    let db = Database::in_memory().expect("in-memory db");
    let bus = EventBus::new(32, 0);
    let mut settings = AppSettings::default();
    settings.automation.mcp_enabled = true;
    settings.automation.mcp_retitle_transcriptions = true;
    settings.automation.mcp_retitle_meetings = true;
    settings.automation.mcp_settings_access = true;
    settings.automation.mcp_manage_annotations = true;
    settings.automation.api_manage_personalization = true;
    settings.automation.mcp_events_enabled = true;
    settings.automation.api_live_events = true;
    settings.automation.api_run_actions = true;
    settings.automation.api_control_recording = true;
    let control = FakeAppControl::new(settings);
    let transport = Arc::new(MockHttpTransport::new());

    let registry = Arc::new(McpToolRegistry::new(
        db.clone(),
        Arc::new(control.clone()),
        bus.clone(),
        policy,
    ));

    let events = if with_events {
        let secrets = Arc::new(InMemorySecretStore::new());
        let mut resolver = MapHostResolver::new();
        resolver.insert(
            "hooks.example.test",
            vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        );
        resolver.insert("rebind.local.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        resolver.insert(
            "lan.home.test",
            vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))],
        );
        resolver.insert(
            "quad100.test",
            vec![IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100))],
        );
        resolver.insert(
            "peer.tailnet.test",
            vec![IpAddr::V4(Ipv4Addr::new(100, 64, 1, 10))],
        );

        Some(Arc::new(
            McpEventsManager::new(transport.clone(), secrets, Arc::new(resolver))
                .with_retry_delays(vec![Duration::from_millis(1)]),
        ))
    } else {
        None
    };

    let server = McpServer::new(registry, Arc::new(control.clone()), events);
    (Arc::new(server), db, bus, control, transport)
}

async fn send_rpc(server: &McpServer, msg: Value, ctx: &McpTransportContext) -> Option<Value> {
    let raw = serde_json::to_string(&msg).unwrap();
    server.handle_raw_json(&raw, ctx).await
}

#[test]
fn saved_search_matches_original_and_corrected_evidence_newest_first() {
    let db = Database::in_memory().unwrap();
    let ctrl = Arc::new(FakeAppControl::new(AppSettings::default()));
    let tools = McpToolRegistry::new(
        db.clone(),
        ctrl,
        EventBus::new(16, 0),
        McpSessionPolicy::full_local(),
    );
    let meetings = MeetingsRepository::new(db.clone());
    let meeting = meetings.create(NewMeeting {
        title:"Pilot review".into(),
        started_at: Some("2026-05-12T00:00:00Z".parse().unwrap()),
        state_json:Some(json!({
            "seq":33,
            "term_corrections":[{"heard":"sail","replacement":"sale"}],
            "scoped_corrections":[{"segment_id":"sg_1","original_text":"sail Wednesday","reverted":false}]
        }).to_string()), ..Default::default()
    }).unwrap();
    meetings
        .add_segment(NewMeetingSegment {
            id: Some("sg_1".into()),
            meeting_id: meeting.id.clone(),
            text: "sail Thursday".into(),
            start_ms: 1400,
            end_ms: 2600,
            ..Default::default()
        })
        .unwrap();
    HistoryRepository::new(db)
        .insert(NewHistoryEntry {
            created_at: Some("2026-05-11T00:00:00Z".parse().unwrap()),
            raw_text: "50% off Thursday sale".into(),
            ..Default::default()
        })
        .unwrap();
    let search = |args| {
        tools
            .call("search_history", &args)
            .unwrap()
            .structured
            .unwrap()["items"]
            .clone()
    };
    let hits = search(json!({"q":"sale"}));
    assert_eq!(hits[0]["kind"], "segment");
    assert_eq!(hits[0]["matched_field"], "corrected_text");
    assert_eq!(hits[0]["is_corrected"], true);
    assert_eq!(hits[0]["state_seq"], 33);
    assert_eq!(hits[0]["ref"], "M-001");
    assert_eq!(hits[0]["excerpt"], "sale Thursday");
    assert_eq!(hits[1]["kind"], "transcription");
    assert_eq!(search(json!({"q":"Wednesday"}))[0]["matched_field"], "text");
    assert_eq!(search(json!({"q":"M-001"}))[0]["matched_field"], "ref");
    assert_eq!(search(json!({"q":"%"})).as_array().unwrap().len(), 1);
    assert_eq!(
        search(json!({"q":"sale", "before":"2026-05-12T00:00:00Z"}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let saved = tools
        .call(
            "get_meeting_segment",
            &json!({"meeting_id":"M-001","segment_id":"sg_1"}),
        )
        .unwrap()
        .structured
        .unwrap();
    assert_eq!(saved["text"], "sail Wednesday");
    assert_eq!(saved["corrected_text"], "sale Thursday");
}

#[test]
fn mcp_history_cursors_are_bounded_to_the_query_and_preserve_references() {
    let db = Database::in_memory().unwrap();
    let ctrl = Arc::new(FakeAppControl::new(AppSettings::default()));
    let tools = McpToolRegistry::new(
        db.clone(),
        ctrl,
        EventBus::new(16, 0),
        McpSessionPolicy::full_local(),
    );
    let history = HistoryRepository::new(db.clone());
    let meetings = MeetingsRepository::new(db);
    for index in 1..=3 {
        history
            .insert(NewHistoryEntry {
                raw_text: format!("Project {index}"),
                ..Default::default()
            })
            .unwrap();
        let meeting = meetings
            .create(NewMeeting {
                title: format!("Planning {index}"),
                state_json: Some(json!({"topic":format!("Milestone {index}")}).to_string()),
                ..Default::default()
            })
            .unwrap();
        for seq in 1..=3 {
            meetings
                .add_segment(NewMeetingSegment {
                    meeting_id: meeting.id.clone(),
                    text: format!("Line {seq}"),
                    seq,
                    start_ms: seq * 1000,
                    end_ms: seq * 1000 + 800,
                    ..Default::default()
                })
                .unwrap();
        }
    }
    let call = |name, args: Value| tools.call(name, &args).unwrap().structured.unwrap();
    for (name, mut args, key) in [
        ("list_transcriptions", json!({}), "id"),
        ("search_history", json!({"q":"Project"}), "record_id"),
        ("list_meetings", json!({"q":"milestone"}), "id"),
        ("list_meeting_segments", json!({"meeting_id":"M-001"}), "id"),
    ] {
        args["limit"] = json!(1);
        let one = call(name, args.clone());
        let cursor = one["next_cursor"].as_str().unwrap();
        let first = &one["items"][0][key];
        assert!(first.is_string(), "{name} {one}");
        args["cursor"] = json!(cursor);
        args["limit"] = json!(2);
        let two = call(name, args.clone());
        let rows = two["items"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{name}");
        assert!(!rows.iter().any(|item| &item[key] == first), "{name}");
        assert!(two["next_cursor"].is_null());
        args[if name == "list_meeting_segments" {
            "meeting_id"
        } else {
            "q"
        }] = json!("M-002");
        assert!(tools.call(name, &args).unwrap().is_error, "{name}");
    }
    let found = call("list_meetings", json!({"q":"M-002"}));
    assert_eq!(found["items"][0]["ref"], "M-002");
    assert_eq!(found["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn mcp_protocol_negotiation_stdio_and_http_transport() {
    let (server, db, bus, control, _) = make_mcp_server(McpSessionPolicy::saved_only(), true);

    // 1. Handshake negotiation (2025-11-25, 2024-11-05, unknown -> latest handshake).
    let init_resp = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }),
        &McpTransportContext::local(),
    )
    .await
    .expect("init reply");
    assert_eq!(init_resp["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init_resp["result"]["serverInfo"]["name"], MCP_SERVER_KEY);

    let fallback_resp = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": { "protocolVersion": "1999-01-01" }
        }),
        &McpTransportContext::local(),
    )
    .await
    .expect("fallback reply");
    assert_eq!(
        fallback_resp["result"]["protocolVersion"],
        LATEST_HANDSHAKE_VERSION
    );

    // 2. Modern 2026-07-28 server/discover & header mismatch (-32020).
    let modern_ctx = McpTransportContext {
        protocol_version_header: Some(MODERN_PROTOCOL_VERSION.to_owned()),
        ..McpTransportContext::local()
    };
    let discover_resp = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "server/discover",
            "params": {
                "_meta": {
                    PROTOCOL_VERSION_META_KEY: MODERN_PROTOCOL_VERSION,
                    CLIENT_CAPABILITIES_META_KEY: {}
                }
            }
        }),
        &modern_ctx,
    )
    .await
    .expect("discover reply");
    assert_eq!(
        discover_resp["result"]["protocolVersion"],
        MODERN_PROTOCOL_VERSION
    );
    assert_eq!(
        discover_resp["result"]["serverInfo"]["name"],
        MCP_SERVER_KEY
    );

    let mismatch_ctx = McpTransportContext {
        protocol_version_header: Some(MODERN_PROTOCOL_VERSION.to_owned()),
        mcp_method_header: Some("tools/call".to_owned()),
        ..McpTransportContext::local()
    };
    let mismatch_resp = send_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/list",
            "params": {
                "_meta": {
                    PROTOCOL_VERSION_META_KEY: MODERN_PROTOCOL_VERSION,
                    CLIENT_CAPABILITIES_META_KEY: {}
                }
            }
        }),
        &mismatch_ctx,
    )
    .await
    .expect("mismatch reply");
    assert_eq!(mismatch_resp["error"]["code"], RPC_HEADER_MISMATCH);

    // 3. Stdio transport round-trip (parse error + notification + tools/list).
    let stdin_data = concat!(
        "{not valid json}\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/list","params":{}}"#,
        "\n"
    );
    let mut out = Vec::new();
    server
        .serve_stdio(Cursor::new(stdin_data.as_bytes()), &mut out)
        .await
        .expect("serve stdio");
    let lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
    // Notification emits no response; only parse error + tools/list emit responses.
    assert_eq!(lines.len(), 2);
    let err_line: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(err_line["error"]["code"], RPC_PARSE_ERROR);
    let list_line: Value = serde_json::from_str(lines[1]).unwrap();
    let tools = list_line["result"]["tools"].as_array().unwrap();
    assert!(tools.len() >= 25);

    // 4. Streamable HTTP POST /mcp mounted on axum router.
    let auth = AuthConfig::loopback(TEST_TOKEN).unwrap();
    let cfg = ApiConfig::in_app_mcp(auth, true);
    let state = Arc::new(ApiState {
        config: cfg,
        db,
        bus,
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control),
        mcp: Some(server),
    });
    let router = build_router(state);

    let skill = |path: &str, authenticated: bool| {
        let mut request = Request::builder()
            .uri(path)
            .header("host", "127.0.0.1:8767");
        if authenticated {
            request = request.header("authorization", format!("Bearer {TEST_TOKEN}"));
        }
        router.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    assert_eq!(skill("/v1/skills", false).await.unwrap().status(), 401);
    let response = skill("/v1/skills", true).await.unwrap();
    let index: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let download = index["skills"][0]["download_path"].as_str().unwrap();
    assert_eq!(skill(download, false).await.unwrap().status(), 401);
    let archive = skill(download, true).await.unwrap();
    assert_eq!(archive.headers()["content-type"], "application/zip");
    assert!(
        archive
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .starts_with(b"PK")
    );
    assert_eq!(
        skill("/v1/skills/missing.zip", true)
            .await
            .unwrap()
            .status(),
        404
    );

    let http_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", "127.0.0.1:8767")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": "get_capabilities", "arguments": {} }
            }))
            .unwrap(),
        ))
        .unwrap();
    let resp = router.clone().oneshot(http_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let rpc: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(rpc["id"], 99);
    assert_eq!(rpc["result"]["isError"], false);

    // Notification over HTTP returns 202 Accepted with empty body.
    let notif_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", "127.0.0.1:8767")
        .header("authorization", format!("Bearer {TEST_TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .unwrap(),
        ))
        .unwrap();
    let notif_resp = router.oneshot(notif_req).await.unwrap();
    assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn mcp_tools_policy_gate_saved_history_meetings_personalize_and_live() {
    // Saved-only policy MUST hide and reject live tools (`a19-live-api-not-served`).
    let (saved_server, _, _, _, _) = make_mcp_server(McpSessionPolicy::saved_only(), false);
    let list_saved = send_rpc(
        &saved_server,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        &McpTransportContext::local(),
    )
    .await
    .unwrap();
    let saved_names: Vec<&str> = list_saved["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(saved_names.contains(&"search_history"));
    assert!(saved_names.contains(&"get_capabilities"));
    assert!(!saved_names.contains(&"start_dictation"));
    assert!(!saved_names.contains(&"run_action"));

    let denied_live = send_rpc(
        &saved_server,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "start_dictation", "arguments": {} }
        }),
        &McpTransportContext::local(),
    )
    .await
    .unwrap();
    assert!(
        denied_live["error"].is_object() || denied_live["result"]["isError"] == Value::Bool(true)
    );

    // Full local policy exposes all 36 tools (28 saved + 8 live).
    let (full_server, db, _, _, _) = make_mcp_server(McpSessionPolicy::full_local(), false);
    let list_full = send_rpc(
        &full_server,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }),
        &McpTransportContext::local(),
    )
    .await
    .unwrap();
    let full_tools = list_full["result"]["tools"].as_array().unwrap();
    assert!(full_tools.len() >= 36);

    // Seed DB and exercise core tools across every category.
    let hist = HistoryRepository::new(db.clone());
    let entry = hist
        .insert(NewHistoryEntry {
            raw_text: "Deploy RustyWhisper automation crate to production".to_owned(),
            title: Some("Deploy Note".to_owned()),
            ..Default::default()
        })
        .unwrap();

    let meetings = MeetingsRepository::new(db.clone());
    let meeting = meetings
        .create(NewMeeting {
            title: "Weekly Review".to_owned(),
            ..Default::default()
        })
        .unwrap();
    let seg = meetings
        .add_segment(NewMeetingSegment {
            meeting_id: meeting.id.clone(),
            speaker_label: Some("Bob".to_owned()),
            text: "Automation tests are green.".to_owned(),
            start_ms: 1000,
            end_ms: 3000,
            ..Default::default()
        })
        .unwrap();
    let _ins = meetings
        .add_insight(NewMeetingInsight {
            meeting_id: meeting.id.clone(),
            kind: "action".to_owned(),
            title: "Ship Wave 3".to_owned(),
            content: "Merge ow-automation after verifier pass.".to_owned(),
            ..Default::default()
        })
        .unwrap();

    async fn call_tool(server: &McpServer, name: &str, args: Value) -> Value {
        let resp = send_rpc(
            server,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }),
            &McpTransportContext::local(),
        )
        .await
        .unwrap();
        assert_eq!(
            resp["result"]["isError"], false,
            "tool {name} failed: {resp}"
        );
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    // History tools: search, get, retitle, tag, annotate, get_annotation.
    let found = call_tool(
        &full_server,
        "search_history",
        json!({ "q": "RustyWhisper" }),
    )
    .await;
    assert!(!found["items"].as_array().unwrap().is_empty());

    let _ = call_tool(
        &full_server,
        "retitle_transcription",
        json!({ "record_id": entry.id, "title": "Updated Deploy Note" }),
    )
    .await;
    let _ = call_tool(
        &full_server,
        "tag_transcription",
        json!({ "record_id": entry.id, "add": "release" }),
    )
    .await;
    let _ = call_tool(
        &full_server,
        "annotate_record",
        json!({
            "record_kind": "transcription",
            "record_id": entry.id,
            "summary": "Release checklist",
            "notes": "Run clippy before merge",
        }),
    )
    .await;
    let ann = call_tool(
        &full_server,
        "get_record_annotation",
        json!({ "record_kind": "transcription", "record_id": entry.id }),
    )
    .await;
    assert_eq!(ann["annotation"]["summary"], "Release checklist");

    let got = call_tool(
        &full_server,
        "get_transcription",
        json!({ "record_id": entry.id }),
    )
    .await;
    assert_eq!(got["entry"]["title"], "Updated Deploy Note");
    assert!(
        got["entry"]["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "release")
    );

    // Meeting tools: list, segments, segment, insights, retitle.
    let m_list = call_tool(&full_server, "list_meetings", json!({})).await;
    assert_eq!(m_list["items"].as_array().unwrap().len(), 1);
    let m_seg = call_tool(
        &full_server,
        "get_meeting_segment",
        json!({ "meeting_id": meeting.id, "segment_id": seg.id }),
    )
    .await;
    assert_eq!(m_seg["speakerLabel"], "Bob");
    let m_ins = call_tool(
        &full_server,
        "get_meeting_insights",
        json!({ "meeting_id": meeting.id }),
    )
    .await;
    assert_eq!(m_ins["insights"].as_array().unwrap().len(), 1);
    let _ = call_tool(
        &full_server,
        "retitle_meeting",
        json!({ "meeting_id": meeting.id, "title": "Wave 3 Review" }),
    )
    .await;

    // Personalization CRUD: dictionary, snippets, app styles.
    let _ = call_tool(
        &full_server,
        "add_dictionary_term",
        json!({ "phrase": "open whisper", "replacement": "OpenWhisper" }),
    )
    .await;
    let dict = call_tool(&full_server, "list_dictionary_terms", json!({})).await;
    assert_eq!(dict["items"].as_array().unwrap().len(), 1);

    let _ = call_tool(
        &full_server,
        "add_snippet",
        json!({ "trigger": "sig", "expansion": "Best regards, RustyWhisper" }),
    )
    .await;
    let snips = call_tool(&full_server, "list_snippets", json!({})).await;
    assert_eq!(snips["items"].as_array().unwrap().len(), 1);

    let _ = call_tool(
        &full_server,
        "upsert_app_style",
        json!({ "app_pattern": "Slack", "tone": "casual" }),
    )
    .await;
    let styles = call_tool(&full_server, "list_app_styles", json!({})).await;
    assert_eq!(styles["items"].as_array().unwrap().len(), 1);

    // The same writes are refused until the user allows them, and nothing is changed.
    let locked = McpToolRegistry::new(
        db.clone(),
        Arc::new(FakeAppControl::new(AppSettings::default())),
        EventBus::new(8, 0),
        McpSessionPolicy::saved_only(),
    );
    for (name, args) in [
        ("add_dictionary_term", json!({ "phrase": "x" })),
        (
            "delete_dictionary_term",
            json!({ "term_id": dict["items"][0]["id"] }),
        ),
        ("add_snippet", json!({ "trigger": "a", "expansion": "b" })),
        (
            "delete_snippet",
            json!({ "snippet_id": snips["items"][0]["id"] }),
        ),
        ("upsert_app_style", json!({ "app_pattern": "Mail" })),
        (
            "delete_app_style",
            json!({ "style_id": styles["items"][0]["id"] }),
        ),
        (
            "tag_transcription",
            json!({ "record_id": entry.id, "add_tag": "t" }),
        ),
        (
            "annotate_record",
            json!({ "record_id": entry.id, "summary": "s" }),
        ),
        (
            "organize_transcriptions",
            json!({ "record_ids": [entry.id], "operation": "archive" }),
        ),
    ] {
        let refused = locked.call(name, &args).expect("listed tool");
        assert!(refused.is_error, "{name} ran without permission");
        assert!(
            refused.text.contains("Settings > API & MCP"),
            "{}",
            refused.text
        );
    }
    let dict = call_tool(&full_server, "list_dictionary_terms", json!({})).await;
    assert_eq!(dict["items"].as_array().unwrap().len(), 1);

    // Live tools succeed when policy allows them.
    let live = call_tool(&full_server, "get_live_state", json!({})).await;
    assert_eq!(live["recording"], false);
    let started = call_tool(&full_server, "start_dictation", json!({})).await;
    assert!(started["job_id"].as_str().is_some());
    let _ = call_tool(&full_server, "stop_dictation", json!({})).await;
    let _ = call_tool(&full_server, "notify_user", json!({ "text": "Ready" })).await;
}

#[tokio::test]
async fn mcp_events_subscribe_challenge_ssrf_signed_delivery_and_persistence() {
    let (server, _, _, control, transport) = make_mcp_server(McpSessionPolicy::full_local(), true);
    let events = server.events().expect("events manager").clone();
    let settings = control.get_settings();

    // 1. events/list returns OpenWhisper catalog.
    let list_resp = send_rpc(
        &server,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "events/list", "params": {} }),
        &McpTransportContext::local(),
    )
    .await
    .unwrap();
    assert!(!list_resp["result"]["events"].as_array().unwrap().is_empty());

    // 2. Tailscale origin SSRF blocks loopback, private LAN, 100.100.100.100, and .local with ERR_FORBIDDEN.
    let sec = new_secret();
    let mut tailscale_settings = settings.clone();
    tailscale_settings.automation.mcp_tailscale_enabled = true;
    for bad_url in [
        "http://127.0.0.1:9000/cb",
        "https://rebind.local.test/cb",
        "https://lan.home.test/cb",
        "https://quad100.test/cb",
        "https://printer.local/cb",
    ] {
        let params = json!({
            "name": "history.saved",
            "arguments": {},
            "delivery": {
                "mode": "webhook",
                "url": bad_url,
                "secret": sec,
            },
        });
        let err = events
            .subscribe(&params, &tailscale_settings, ORIGIN_TAILSCALE)
            .await
            .expect_err("SSRF URL should be blocked");
        assert_eq!(err.code, ERR_FORBIDDEN);
    }

    // 3. Valid subscription with challenge echo succeeds and produces deterministic sub_ ID.
    transport.set_handler(|req| {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        if let Some(challenge) = body.get("challenge").and_then(Value::as_str) {
            return Ok(HttpResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: serde_json::to_vec(&json!({ "challenge": challenge })).unwrap(),
            });
        }
        Ok(HttpResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: b"{}".to_vec(),
        })
    });

    let sub1 = events
        .subscribe(
            &json!({
                "name": "history.saved",
                "arguments": {},
                "delivery": {
                    "mode": "webhook",
                    "url": "https://hooks.example.test/mcp-events",
                    "secret": sec,
                },
                "ttlMs": 60_000,
            }),
            &settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("subscribe");
    let sub_id = sub1["id"].as_str().unwrap().to_owned();
    assert!(sub_id.starts_with("sub_"));

    // Rotating the secret keeps the same deterministic subscription ID and delivers dual signatures.
    let sec2 = new_secret();
    let sub2 = events
        .subscribe(
            &json!({
                "name": "history.saved",
                "arguments": {},
                "delivery": {
                    "mode": "webhook",
                    "url": "https://hooks.example.test/mcp-events",
                    "secret": sec2,
                },
                "ttlMs": 60_000,
            }),
            &settings,
            ORIGIN_LOCAL,
        )
        .await
        .expect("refresh/rotate");
    assert_eq!(sub2["id"], sub_id);

    // Deliver a matching event -> verify X-MCP-Subscription-Id and dual-signature verification.
    let bus_ev = BusEvent {
        id: "evt_mcp_1".to_owned(),
        seq: 7,
        v: 1,
        event_type: "history.saved".to_owned(),
        time: "2026-01-01T00:00:00.000Z".to_owned(),
        data: json!({ "record_id": "rec-99", "text": "hello mcp events" }),
        app_event: None,
        entry_ids: Vec::new(),
    };
    let (ok_count, fail_count) = events.deliver_event(&bus_ev, &settings).await;
    assert_eq!(ok_count, 1);
    assert_eq!(fail_count, 0);

    let last_req = transport.captured_requests().pop().expect("delivery req");
    assert_eq!(
        last_req
            .headers
            .get("X-MCP-Subscription-Id")
            .map(String::as_str),
        Some(sub_id.as_str())
    );
    let ts: i64 = last_req.headers["webhook-timestamp"].parse().unwrap();
    assert!(verify_signature(
        &sec2,
        &last_req.headers,
        &last_req.body,
        300,
        Some(ts)
    ));
    assert!(verify_signature(
        &sec,
        &last_req.headers,
        &last_req.body,
        300,
        Some(ts)
    ));

    // Persistence saves subscription metadata WITHOUT writing the secret to disk.
    let dir = tempfile::tempdir().expect("tempdir");
    let save_path = dir.path().join("mcp_subscriptions.json");
    events.save_to_file(&save_path).expect("save subs");
    let disk_contents = std::fs::read_to_string(&save_path).unwrap();
    assert!(disk_contents.contains(&sub_id));
    assert!(!disk_contents.contains(&sec));
    assert!(!disk_contents.contains(&sec2));

    // Unsubscribe succeeds.
    events
        .unsubscribe(
            &json!({
                "name": "history.saved",
                "arguments": {},
                "delivery": {
                    "mode": "webhook",
                    "url": "https://hooks.example.test/mcp-events",
                },
            }),
            &settings,
        )
        .expect("unsubscribe");
    assert_eq!(events.subscription_count(), 0);
}

#[tokio::test]
async fn claude_channel_bridge_and_openwhisper_setup_snippets() {
    let link = Arc::new(FakeChannelLink::new());
    let bridge = ChannelBridgeServer::new(link.clone());

    // 1. initialize declares claude/channel capability and OpenWhisper instructions.
    let init = bridge
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-11-25" }
            })
            .to_string(),
        )
        .await
        .expect("init");
    assert!(init["result"]["capabilities"]["experimental"]["claude/channel"].is_object());
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("source=\"openwhisper\""));

    // 2. server/discover deliberately returns -32601 so Claude Code stays on 2025-11-25 wire.
    let disc = bridge
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "server/discover",
                "params": {}
            })
            .to_string(),
        )
        .await
        .expect("discover");
    assert_eq!(disc["error"]["code"], RPC_METHOD_NOT_FOUND);

    // 3. tools/list exposes `reply`, and calling `reply` hits FakeChannelLink.
    let tools = bridge
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list",
                "params": {}
            })
            .to_string(),
        )
        .await
        .unwrap();
    assert_eq!(tools["result"]["tools"][0]["name"], "reply");

    let reply_call = bridge
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "reply",
                    "arguments": { "text": "Build is green!", "title": "Claude" }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    assert_eq!(reply_call["result"]["isError"], false);
    assert_eq!(
        link.recorded_notifications(),
        vec![("Build is green!".to_owned(), "Claude".to_owned())]
    );

    // 4. SSE parser turns channel.message into notifications/claude/channel and deduplicates gap.
    let mut parser = SseParser::new("");
    let sse_lines = [
        "retry: 2000",
        "",
        "id: 10",
        "event: channel.message",
        r#"data: {"id":"evt_1","seq":10,"v":1,"type":"channel.message","ts":"2026-01-01T00:00:00Z","data":{"text":"Refactor router","origin":"dictated","job_id":"job-7","app":{"name":"VS Code"}}}"#,
        "",
        "event: events.gap",
        r#"data: {"type":"events.gap","data":{"reason":"evicted","missed":2}}"#,
        "",
        "event: events.gap",
        r#"data: {"type":"events.gap","data":{"reason":"evicted","missed":1}}"#,
        "",
    ];
    let frames: Vec<_> = sse_lines.iter().filter_map(|l| parser.feed(l)).collect();
    assert_eq!(frames.len(), 3);

    let n1 = bridge.handle_sse_frame(&frames[0]).expect("channel notif");
    assert_eq!(n1["method"], "notifications/claude/channel");
    assert_eq!(n1["params"]["content"], "Refactor router");
    assert_eq!(n1["params"]["meta"]["origin"], "dictated");
    assert_eq!(n1["params"]["meta"]["app"], "VS Code");

    let n2 = bridge.handle_sse_frame(&frames[1]).expect("first gap");
    assert_eq!(n2["params"]["content"], GAP_NOTICE);
    // Duplicate consecutive evicted gap notice is suppressed until a real message arrives.
    assert!(bridge.handle_sse_frame(&frames[2]).is_none());

    let mut meta = BTreeMap::new();
    meta.insert("origin".to_owned(), "dictated".to_owned());
    let tag = format_channel_tag("hello", &meta);
    assert_eq!(
        tag,
        r#"<channel source="openwhisper" origin="dictated">hello</channel>"#
    );

    // 5. Setup snippet generator uses OpenWhisper branding & ports everywhere.
    let mcp_url = "http://127.0.0.1:8767/mcp";
    let cfg: Value = serde_json::from_str(&client_config(mcp_url, Some("tok123"))).unwrap();
    assert!(cfg["mcpServers"][MCP_SERVER_KEY].is_object());
    assert!(claude_command(mcp_url, None).contains("openwhisper"));
    assert!(chatgpt_config(mcp_url, None).contains("8767"));
    let ch_cfg: Value =
        serde_json::from_str(&claude_channel_config(Path::new("openwhisper-cli"), None)).unwrap();
    assert!(ch_cfg["mcpServers"][MCP_SERVER_KEY].is_object());
    assert!(claude_channel_command().contains("openwhisper"));
    assert!(
        curl_events_example("http://127.0.0.1:8767", None)
            .contains("http://127.0.0.1:8767/v1/events")
    );
    let prompt = agent_prompt(mcp_url, None, None);
    assert!(prompt.contains("RustyWhisper"));
    assert!(!prompt.to_lowercase().contains("fiorivoce"));
}

#[tokio::test]
async fn channel_bridge_live_sse_loopback_push_reconnect_gap_and_reply() {
    use std::sync::Mutex;

    use axum::middleware::{self, Next};
    use ow_automation::api::RecordedControlCall;
    use ow_automation::hooks::LABEL_CLAUDE_CHANNEL;
    use ow_automation::mcp::{ChannelSseConfig, LiveApiChannelLink};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let db = Database::in_memory().expect("in-memory db");
    // Tiny ring buffer (capacity 2) so publishing 3 events while disconnected triggers `events.gap` (evicted).
    let bus = EventBus::new(2, 0);
    let mut settings = AppSettings::default();
    settings.automation.api_live_events = true;
    settings.automation.api_run_actions = true;
    let control = FakeAppControl::new(settings);

    let auth = AuthConfig::loopback(TEST_TOKEN).unwrap();
    let mut cfg = ApiConfig::in_app_mcp(auth, true);
    cfg.sse_ping_interval = Duration::from_millis(25);
    let state = Arc::new(ApiState {
        config: cfg,
        db,
        bus: bus.clone(),
        leases: FilterLeaseRegistry::new(),
        control: Arc::new(control.clone()),
        mcp: None,
    });

    // Spy middleware recording `Last-Event-ID` on every `GET /v1/events` connection.
    let recorded_last_ids: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let spy_ids = Arc::clone(&recorded_last_ids);
    let router = build_router(state).layer(middleware::from_fn(
        move |req: axum::extract::Request, next: Next| {
            let spy = Arc::clone(&spy_ids);
            async move {
                if req.uri().path() == "/v1/events" {
                    let id = req
                        .headers()
                        .get("last-event-id")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    spy.lock().expect("spy lock").push(id);
                }
                next.run(req).await
            }
        },
    ));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());

    let (srv_shutdown_tx, srv_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = srv_shutdown_rx.await;
            })
            .await;
    });

    // Wire ChannelBridgeServer over in-memory duplex stdio pipes against the real loopback Live API.
    let link = Arc::new(LiveApiChannelLink::new(&base_url, TEST_TOKEN));
    let bridge = Arc::new(
        ChannelBridgeServer::new(link).with_live_sse(
            ChannelSseConfig::new(&base_url, TEST_TOKEN)
                .with_backoff(Duration::from_millis(25), Duration::from_millis(100)),
        ),
    );

    let (mut client_stdin, server_stdin) = tokio::io::duplex(16 * 1024);
    let (server_stdout, client_stdout) = tokio::io::duplex(16 * 1024);
    let bridge_task = tokio::spawn({
        let bridge = Arc::clone(&bridge);
        async move {
            bridge
                .serve_stdio(BufReader::new(server_stdin), server_stdout)
                .await
        }
    });

    let mut out_lines = BufReader::new(client_stdout).lines();

    async fn read_json(lines: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("stdout line timeout")
            .expect("stdout read ok")
            .expect("stdout not eof");
        serde_json::from_str(&line).expect("valid json line")
    }

    // 1. Handshake (`initialize` + `notifications/initialized`) starts live SSE subscriber.
    client_stdin
        .write_all(
            format!(
                "{}\n{}\n",
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": { "protocolVersion": "2025-11-25" }
                }),
                json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                })
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    client_stdin.flush().await.unwrap();

    let init_reply = read_json(&mut out_lines).await;
    assert_eq!(init_reply["id"], 1);
    assert!(init_reply["result"]["capabilities"]["experimental"]["claude/channel"].is_object());

    // Wait for background SSE forwarder to connect & subscribe as `claude-channel`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "SSE forwarder did not connect to /v1/events"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 2. Live push: publishing `channel.message` pushes `notifications/claude/channel` to stdout.
    bus.publish_raw(
        "channel.message",
        json!({
            "text": "Run cargo test",
            "origin": "dictated",
            "job_id": "job-1",
            "app": { "name": "Terminal" }
        }),
        true,
    )
    .unwrap();
    let notif1 = read_json(&mut out_lines).await;
    assert_eq!(notif1["method"], "notifications/claude/channel");
    assert_eq!(notif1["params"]["content"], "Run cargo test");
    assert_eq!(notif1["params"]["meta"]["origin"], "dictated");
    assert_eq!(notif1["params"]["meta"]["app"], "Terminal");

    // 3. `reply` tool call dispatches HTTP POST /v1/notify through LiveApiChannelLink.
    client_stdin
        .write_all(
            format!(
                "{}\n",
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "reply",
                        "arguments": { "text": "All tests pass!", "title": "Claude" }
                    }
                })
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    client_stdin.flush().await.unwrap();

    let reply_resp = read_json(&mut out_lines).await;
    assert_eq!(reply_resp["id"], 2);
    assert_eq!(reply_resp["result"]["isError"], false);
    assert_eq!(reply_resp["result"]["content"][0]["text"], "Shown.");
    assert!(
        control
            .recorded_calls()
            .contains(&RecordedControlCall::Notify {
                text: "All tests pass!".to_owned(),
                title: Some("Claude".to_owned()),
            })
    );

    // 4. Force SSE drop (revoking api_live_events closes the stream on the next 25ms ping tick).
    control.mutate_settings(|s| s.automation.api_live_events = false);
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)) > 0 {
        assert!(
            tokio::time::Instant::now() < drop_deadline,
            "SSE stream did not close after revoking live events permission"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Publish 3 events while disconnected into capacity-2 ring buffer -> seq 2 evicted, 3 & 4 kept!
    bus.publish_raw(
        "channel.message",
        json!({ "text": "Evicted msg 2", "origin": "dictated" }),
        true,
    )
    .unwrap();
    bus.publish_raw(
        "channel.message",
        json!({ "text": "Replayed msg 3", "origin": "dictated" }),
        true,
    )
    .unwrap();
    bus.publish_raw(
        "channel.message",
        json!({ "text": "Replayed msg 4", "origin": "program" }),
        true,
    )
    .unwrap();

    // Re-enable live events -> SSE forwarder reconnects with `Last-Event-ID: 1`!
    control.mutate_settings(|s| s.automation.api_live_events = true);

    let gap_notif = read_json(&mut out_lines).await;
    assert_eq!(gap_notif["method"], "notifications/claude/channel");
    assert_eq!(gap_notif["params"]["content"], GAP_NOTICE);
    assert_eq!(gap_notif["params"]["meta"]["origin"], "openwhisper");

    let replay3 = read_json(&mut out_lines).await;
    assert_eq!(replay3["params"]["content"], "Replayed msg 3");
    assert_eq!(replay3["params"]["meta"]["origin"], "dictated");

    let replay4 = read_json(&mut out_lines).await;
    assert_eq!(replay4["params"]["content"], "Replayed msg 4");
    assert_eq!(replay4["params"]["meta"]["origin"], "program");

    // Verify reconnect carried `Last-Event-ID: 1`.
    let seen_ids = recorded_last_ids.lock().expect("spy lock").clone();
    assert!(
        seen_ids.first() == Some(&None),
        "first connect must not send Last-Event-ID: {seen_ids:?}"
    );
    assert!(
        seen_ids.iter().any(|id| id.as_deref() == Some("1")),
        "reconnect must send Last-Event-ID: 1: {seen_ids:?}"
    );

    // 5. Closing stdin shuts down serve_stdio and its background SSE task cleanly.
    drop(client_stdin);
    let serve_res = tokio::time::timeout(Duration::from_secs(5), bridge_task)
        .await
        .expect("bridge shutdown timeout")
        .expect("bridge join ok");
    assert!(serve_res.is_ok());

    let _ = srv_shutdown_tx.send(());
    let _ = srv_handle.await;
}
