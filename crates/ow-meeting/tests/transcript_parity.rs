//! Protocol transcript replay tests (`meeting_api.py` & `meeting_ws.py`),
//! privacy invariants, and `tools/perf/budgets.json` performance assertions for `ow-meeting`.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use ow_ai::error::CancelToken;
use ow_ai::judge::{FastJudge, REVIEW_NEEDS_LOCAL_JUDGE, VOICE_NEEDS_LOCAL_JUDGE};
use ow_core::{AppSettings, InsightReviewSensitivity, MeetingSpeakerIdBackend};
use ow_db::{Database, HistoryFilter, HistoryRepository, MeetingsRepository, NewHistoryEntry};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
use ow_meeting::agent::{MeetingToolHost, REVOKED_AGENT_SOURCES_MESSAGE, StoreToolHost};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
use ow_meeting::capture::FakeMeetingAudioPort;
use ow_meeting::consent::{
    ConsentDecision, ConsentDestination, ScriptedConsentGate, resolve_meeting_speaker_backend,
};
use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
use ow_meeting::intel::{
    CombinedReadSources, InsightReviewer, KnowledgeFolderIndex, MeetingRecallService,
    VoiceCommandListener,
};
use ow_meeting::refinalize::RefinalizeCoordinator;
use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, StoredSegment};
use ow_meeting::web::{
    DashboardServer, DashboardServerConfig, DashboardState, TokenPair, WsHub, build_router,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

struct StubJudge {
    local: bool,
}

#[async_trait]
impl FastJudge for StubJudge {
    async fn judge(
        &self,
        _state: &Value,
        _questions: &Value,
        _timeout_s: Option<f64>,
        _cancel: &CancelToken,
    ) -> Option<Value> {
        Some(json!({}))
    }

    fn model(&self) -> String {
        if self.local { "local-jev" } else { "cloud-jev" }.to_owned()
    }

    fn is_local(&self) -> bool {
        self.local
    }
}

async fn send_http(app: &axum::Router, req: Request<Body>) -> (StatusCode, Value, String) {
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let val = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, val, text)
}

fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

/// Replay `tools/parity/transcripts/meeting_api.py` & `tools/parity/transcripts/meeting_ws.py`.
#[tokio::test]
async fn transcript_meeting_api_and_ws_tokens_close_codes_consent_and_respeakers() {
    let tmp = tempdir().expect("tmp");
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(dist.join("assets")).expect("mkdir dist");
    std::fs::write(
        dist.join("index.html"),
        "<html><body>RustyWhisper Dashboard</body></html>",
    )
    .expect("index.html");
    std::fs::write(dist.join("assets/app.js"), "console.log('ok');").expect("app.js");

    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    let asr = Arc::new(MeetingAsrWorker::new(
        Arc::clone(&speech) as Arc<dyn SpeechBackend>,
        MeetingAsrConfig {
            preview_enabled: false,
            ..Default::default()
        },
    ));
    // Scripted consent: Meeting 1 declined, dashboard cloud toggle declined
    let consent = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![
        ConsentDecision::declined("AI insights stay off"),
        ConsentDecision::declined("Not approved from browser"),
    ]));
    let dest = ConsentDestination::builtin_llm("openrouter", "OpenRouter", "openrouter/free", true);

    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: Arc::clone(&repo),
        audio_port: Arc::new(FakeMeetingAudioPort::new()),
        asr_worker: asr,
        diarizer: None,
        consent_gate: Arc::clone(&consent) as Arc<dyn ow_meeting::MeetingConsentGate>,
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));

    let started = engine
        .start(MeetingStartOptions {
            title: "Transcript Parity Meeting".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            request_ai_insights: true,
            insights_destination: Some(dest.clone()),
            ..Default::default()
        })
        .await
        .expect("start meeting");
    // Declined consent starts transcript-only
    assert!(!started.cloud_enabled);
    let host = started.host_token.clone();
    let guest = started.guest_token.clone();
    let mid = started.meeting_id.clone();

    let mut settings = AppSettings::default();
    // Even if settings say openai, resolve_meeting_speaker_backend reads Local (a10-openai-speakers-read-local)
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );

    let hub = Arc::new(WsHub::new(Arc::clone(&engine), "http://127.0.0.1"));
    let dash_state = Arc::new(DashboardState {
        engine: Arc::clone(&engine),
        repo: Arc::clone(&repo),
        hub: Arc::clone(&hub),
        refinalize: Arc::new(RefinalizeCoordinator::new()),
        consent_gate: Arc::clone(&consent) as Arc<dyn ow_meeting::MeetingConsentGate>,
        spool_root: tmp.path().to_path_buf(),
        dist_dir: Some(dist),
        base_url: std::sync::Mutex::new("http://127.0.0.1".to_owned()),
        settings,
        insights_destination: Some(dest),
        fast_judge: None,
        report_runner: None,
        rerun_core_factory: None,
        read_sources: None,
        controls: None,
        fallback_tokens: Some(TokenPair {
            host: "offline_host".into(),
            guest: "offline_guest".into(),
        }),
    });
    let app = build_router(Arc::clone(&dash_state));

    let store = engine.active_store().unwrap();
    let private =
        json!({"op":"add_custom_report","request":"Private planning","markdown":"host-only draft"});
    assert!(store.apply(ActorType::Host, None, std::slice::from_ref(&private))[0].ok);
    let read = |path: String| Request::get(path).body(Body::empty()).unwrap();
    let (code, _, _) = send_http(
        &app,
        read(format!("/api/meetings/{mid}/state?token={guest}")),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (_, host_state, _) = send_http(
        &app,
        read(format!("/api/meetings/{mid}/state?token={host}")),
    )
    .await;
    assert_eq!(
        host_state["state"]["custom_reports"][0]["markdown"],
        "host-only draft"
    );
    let (_, detail, _) = send_http(
        &app,
        read(format!(
            "/api/meetings/{mid}?include_transcript=0&token={host}"
        )),
    )
    .await;
    assert_eq!(detail["segments"], json!([]));
    assert_eq!(detail["transcript_included"], false);
    assert_eq!(detail["meeting"]["id"], mid);

    // --- meeting_api.py checks ---
    // Pages, assets, disabled /docs & /openapi.json
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/m/{host}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/m/{guest}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_http(
            &app,
            Request::get("/m/not-a-token").body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_http(
            &app,
            Request::get("/assets/app.js").body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_http(&app, Request::get("/docs").body(Body::empty()).unwrap())
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_http(
            &app,
            Request::get("/openapi.json").body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    // Session role + last token query param wins
    assert_eq!(
        send_http(
            &app,
            Request::get("/api/session").body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (st_sess, sess_g, _) = send_http(
        &app,
        Request::get(format!("/api/session?token=wrong&token={guest}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_sess, StatusCode::OK);
    assert_eq!(sess_g["role"], "guest");

    assert_eq!(sess_g["meeting"]["id"], mid);
    assert!(sess_g.get("voice_commands").is_some());
    assert!(sess_g["state"].get("custom_reports").is_none());
    assert!(!sess_g.to_string().contains("host-only draft"));
    assert!(!sess_g.to_string().contains(&host));
    // Guest forbidden from /api/meetings history, /api/meeting/end, /api/meeting/tokens/regenerate
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/api/meetings?token={guest}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_http(
            &app,
            Request::post(format!("/api/meeting/end?token={guest}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send_http(
            &app,
            Request::post(format!("/api/meeting/tokens/regenerate?token={guest}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // Host browser cloud opt-in requires fresh desktop approval (declined -> 403)
    assert_eq!(
        send_http(
            &app,
            Request::post(format!("/api/meeting/cloud?token={host}"))
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // Non-uploading /respeakers on active meeting -> 409, and on ended meeting -> never uploads (400)
    assert_eq!(
        send_http(
            &app,
            Request::post(format!("/api/meetings/{mid}/respeakers?token={host}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    // Exports (md/json/txt succeed for host; pdf -> 400; guest -> 403)
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/api/export/md?token={host}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/api/export/pdf?token={host}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_http(
            &app,
            Request::get(format!("/api/export/md?token={guest}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // --- meeting_ws.py checks ---
    let server = DashboardServer::start(DashboardServerConfig::default(), Arc::clone(&dash_state))
        .await
        .expect("start ws server");
    let addr = server.local_addr();

    // 4401: invalid or missing token
    for url in [
        format!("ws://{addr}/ws"),
        format!("ws://{addr}/ws?token=nope"),
    ] {
        let (mut ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("connect");
        let close = ws.next().await.expect("close").expect("ok");
        assert!(matches!(close, WsMessage::Close(Some(cf)) if u16::from(cf.code) == 4401));
    }

    // 4400: missing or blank guest name
    for url in [
        format!("ws://{addr}/ws?token={guest}"),
        format!("ws://{addr}/ws?token={guest}&name=%20%20%20"),
    ] {
        let (mut ws, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("connect");
        let close = ws.next().await.expect("close").expect("ok");
        assert!(matches!(close, WsMessage::Close(Some(cf)) if u16::from(cf.code) == 4400));
    }

    // Host + Guest connect -> duplicate guest_id with different name closes 4409
    let (mut host_ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token={host}"))
        .await
        .expect("host ws");
    let h_hello: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(h_hello["type"], "hello");
    assert_eq!(h_hello["role"], "host");

    let (mut guest_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws?token={guest}&name=Sam&guest_id=g_1"
    ))
    .await
    .expect("guest ws");
    let g_hello: Value =
        serde_json::from_str(&guest_ws.next().await.unwrap().unwrap().into_text().unwrap())
            .unwrap();
    assert_eq!(g_hello["type"], "hello");
    assert_eq!(g_hello["role"], "guest");
    assert!(g_hello["state"].get("custom_reports").is_none());
    assert!(g_hello.get("agent_activity").is_none());
    assert!(h_hello["agent_activity"].is_array());
    assert_eq!(g_hello["seq"], g_hello["state"]["seq"]);
    assert_eq!(g_hello["meeting"]["id"], mid);
    assert!(g_hello["participant_id"].is_string());
    assert!(!g_hello.to_string().contains(&host));
    assert!(g_hello["urls"]["guest"].as_str().unwrap().ends_with(&guest));
    assert_eq!(
        h_hello["state"]["custom_reports"][0]["markdown"],
        "host-only draft"
    );

    let (mut trudy_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws?token={guest}&name=Trudy&guest_id=g_1"
    ))
    .await
    .expect("trudy ws");
    let close_4409 = trudy_ws.next().await.expect("close").expect("ok");
    assert!(matches!(close_4409, WsMessage::Close(Some(cf)) if u16::from(cf.code) == 4409));

    // Guest adds user_notes (allowed) and attempts set_title (rejected)
    guest_ws
        .send(WsMessage::Text(
            json!({"type":"action","client_action_id":"ca_1","op":{"op":"add_item","card":"user_notes","text":"Guest note"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let mut got_ok = false;
    for _ in 0..5 {
        let v: Value =
            serde_json::from_str(&guest_ws.next().await.unwrap().unwrap().into_text().unwrap())
                .unwrap();
        if v["type"] == "action_result" && v["client_action_id"] == "ca_1" {
            assert_eq!(v["ok"], true);
            got_ok = true;
            break;
        }
    }
    assert!(got_ok);

    guest_ws
        .send(WsMessage::Text(
            json!({"type":"action","client_action_id":"ca_2","op":{"op":"set_title","text":"No"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let mut got_denied = false;
    for _ in 0..5 {
        let v: Value =
            serde_json::from_str(&guest_ws.next().await.unwrap().unwrap().into_text().unwrap())
                .unwrap();
        if v["type"] == "action_result" && v["client_action_id"] == "ca_2" {
            assert_eq!(v["ok"], false);
            got_denied = true;
            break;
        }
    }
    assert!(got_denied);

    // Host sends set_title + ping -> pong
    host_ws
        .send(WsMessage::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    let mut got_pong = false;
    for _ in 0..5 {
        let v: Value =
            serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap())
                .unwrap();
        if v["type"] == "pong" {
            got_pong = true;
            break;
        }
    }
    assert!(got_pong);

    // A30-08 and A30-36: events are delivered after commit and ties are
    // ordered by start and ID, independent of interleaved capture order.
    let line = |id: &str, start_s: f64| StoredSegment {
        id: id.into(),
        seq: 0,
        channel: "mic".into(),
        start_s,
        end_s: start_s + 0.5,
        text: id.into(),
        speaker_label: None,
        speaker_participant_id: None,
        speaker_pinned: false,
        speaker_source: "channel".into(),
    };
    let store = engine.active_store().unwrap();
    let draft = vec![line("sg_b", 12.), line("sg_a", 12.)];
    store.append_segments(draft.clone()).unwrap();
    let first: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(first["type"], "segments");
    assert_eq!(first["items"][0]["id"], "sg_b");
    assert!(first.get("removed_ids").is_none());

    let page = |cursor: &str| {
        Request::get(format!(
            "/api/transcript?token={guest}&limit=1&cursor={cursor}"
        ))
        .body(Body::empty())
        .unwrap()
    };
    let (_, data, _) = send_http(&app, page("")).await;
    assert_eq!(data["items"][0]["id"], "sg_a", "{data:?}");
    let cursor = data["next_cursor"].as_str().unwrap();
    // Python encodes [12.0,"sg_a"] as unpadded URL-safe base64.
    assert_eq!(cursor, "WzEyLjAsInNnX2EiXQ");
    store.append_segments(vec![line("sg_earlier", 3.)]).unwrap();
    let (_, data, _) = send_http(&app, page(cursor)).await;
    assert_eq!(data["items"][0]["id"], "sg_b");
    assert!(data["next_cursor"].is_null());

    store.replace_segments(vec![line("sg_final", 12.)]).unwrap();
    for ws in [&mut host_ws, &mut guest_ws] {
        let replacement = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let v: Value =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                if v["type"] == "segments" && v.get("removed_ids").is_some() {
                    break v;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            replacement["removed_ids"],
            json!(["sg_b", "sg_a", "sg_earlier"])
        );
        assert_eq!(replacement["items"][0]["id"], "sg_final");
    }
    let edits = [private, json!({"op":"set_title", "text":"Public update"})];
    let results = store.apply(ActorType::Host, None, &edits);
    assert!(results.iter().all(|r| r.ok), "{results:?}");
    for (is_host, ws) in [(true, &mut host_ws), (false, &mut guest_ws)] {
        let raw = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let raw = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let v: Value = serde_json::from_str(&raw).unwrap();
                if v["type"] == "patch" && v["state"]["title"] == "Public update" {
                    assert_eq!(
                        v["ops"].as_array().unwrap().len(),
                        if is_host { 2 } else { 1 }
                    );
                    assert_eq!(
                        v["results"].as_array().unwrap().len(),
                        if is_host { 2 } else { 1 }
                    );
                    break raw;
                }
            }
        })
        .await
        .unwrap();
        for field in ["custom_report", "Private planning", "host-only draft"] {
            assert_eq!(raw.contains(field), is_host);
        }
    }

    // End meeting and confirm /respeakers STILL never uploads even after meeting ends (`a30-dashboard-speakers-local`)
    engine
        .end(&ow_engine::CancellationToken::none())
        .await
        .expect("end");
    for ws in [&mut host_ws, &mut guest_ws] {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let mut ended = false;
            loop {
                match ws.next().await.unwrap().unwrap() {
                    WsMessage::Text(raw) => {
                        let frame: Value = serde_json::from_str(&raw).unwrap();
                        if frame["type"] == "meeting_ended" {
                            assert_eq!(frame["status"], "ended");
                            ended = true;
                        }
                    }
                    WsMessage::Close(Some(frame)) => {
                        assert_eq!(u16::from(frame.code), 1000);
                        assert!(ended);
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(
        send_http(&app, read(format!("/api/session?token={guest}")))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (st_respk, _, _) = send_http(
        &app,
        Request::post(format!("/api/meetings/{mid}/respeakers?token={host}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_respk, StatusCode::BAD_REQUEST);
    let (_, first, _) = send_http(&app, read(format!("/api/meetings/{mid}?token={host}"))).await;
    assert_eq!(first["segments"][0]["id"], "sg_final");
    assert_eq!(first["transcript_included"], true);
    let (_, seg, _) = send_http(
        &app,
        read(format!(
            "/api/meetings/{mid}/segments/sg_final?token={host}"
        )),
    )
    .await;
    assert_eq!(seg["id"], "sg_final");
    server.stop().await;
}

/// Verify `a29-local-meeting-judgments` & `a29-revoked-agent-reads`.
#[tokio::test]
async fn local_only_fast_judge_and_revoked_agent_read_denial() {
    let tmp = tempdir().expect("tmp");
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let recall = Arc::new(MeetingRecallService::new(Arc::clone(&repo)));
    let knowledge = KnowledgeFolderIndex::new(tmp.path().to_path_buf());
    let sources = Arc::new(CombinedReadSources::new(
        "m1",
        Some(recall),
        Some(knowledge),
    ));

    let store = Arc::new(MeetingStateStore::new(MeetingState::new("m1", "T"), None));

    // Cloud judge is rejected for voice commands and insight review
    let cloud_judge: Arc<dyn FastJudge> = Arc::new(StubJudge { local: false });
    let vc = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::clone(&cloud_judge)),
        Some(vec!["note taker".to_owned()]),
    );
    let wake_seg = StoredSegment {
        id: "sg_wake".to_owned(),
        seq: 1,
        start_s: 0.0,
        end_s: 2.0,
        text: "Hey note taker, flag that as a risk".to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    };
    let vc_outcome = vc.observe(&wake_seg).await;
    assert!(vc_outcome.triggered);
    assert_eq!(vc_outcome.applied_ops, 0);
    assert_eq!(
        vc_outcome.feedback.as_ref().map(|f| f.message.as_str()),
        Some(VOICE_NEEDS_LOCAL_JUDGE)
    );

    let reviewer = InsightReviewer::new(
        Some(Arc::clone(&cloud_judge)),
        InsightReviewSensitivity::Normal,
        12.0,
    );
    let rev_outcome = reviewer.run(&store).await;
    assert_eq!(rev_outcome.status, "unavailable");
    assert_eq!(rev_outcome.message, REVIEW_NEEDS_LOCAL_JUDGE);

    // Revoked agent cannot read past meetings or knowledge folder (`a29-revoked-agent-reads`)
    let host = StoreToolHost::new(Arc::clone(&store), "agent", sources);
    host.revoke();

    let past = host.execute_tool("search_past_meetings", &json!({"query": "budget"}));
    assert!(!past.ok);
    assert_eq!(past.payload["disabled"], true);
    assert_eq!(past.payload["hits"], json!([]));
    assert_eq!(past.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);

    let ctx = host.execute_tool("search_context_files", &json!({"query": "spec"}));
    assert!(!ctx.ok);
    assert_eq!(ctx.payload["disabled"], true);
    assert_eq!(ctx.payload["hits"], json!([]));
    assert_eq!(ctx.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);
}

/// Performance assertions aligned with `tools/perf/budgets.json` and `tools/perf/baseline-openwhisper.json`:
/// - `history_refresh_100_ms`: 100-entry history query refresh (budget <= 1.9 ms in release; verified fast in debug)
/// - `meeting_state_runtime_write_ms`, `meeting_state_summary_patch_ms`, `meeting_state_card_edit_ms`
///   on a ~739,068-byte meeting state document backed by SQLite.
#[test]
fn perf_budgets_history_100_refresh_and_large_meeting_state_writes() {
    let tmp = tempdir().expect("tmp");

    // 1. 100-entry history refresh latency (`history_refresh_100_ms`)
    let hist_db = Database::open(tmp.path().join("perf_history.db")).expect("open history db");
    let hist_repo = HistoryRepository::new(hist_db);
    for i in 0..100 {
        hist_repo
            .insert(NewHistoryEntry {
                id: Some(format!("hist_{i:03}")),
                raw_text: format!(
                    "Dictation number {i} discussing release milestones and performance budgets."
                ),
                created_at: Some(
                    format!("2026-10-03T12:{:02}:{:02}Z", i / 60, i % 60)
                        .parse()
                        .expect("ts"),
                ),
                model: Some("parakeet-v3".to_owned()),
                ..NewHistoryEntry::default()
            })
            .expect("insert history row");
    }

    let mut refresh_ms = Vec::with_capacity(25);
    for _ in 0..25 {
        let t0 = Instant::now();
        let rows = hist_repo
            .list(&HistoryFilter {
                limit: 100,
                ..HistoryFilter::default()
            })
            .expect("list 100");
        assert_eq!(rows.entries.len(), 100);
        refresh_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let hist_p50 = median_ms(&mut refresh_ms);
    eprintln!(
        "[PERF] history_refresh_100_ms p50 = {hist_p50:.3} ms (budget: 1.9 ms, baseline: 1.62 ms)"
    );
    // Generous ceiling in unoptimized debug builds while ensuring no pathological regression
    assert!(
        hist_p50 < 50.0,
        "history_refresh_100_ms regressed badly: {hist_p50:.3} ms"
    );

    // 2. Large (~739 KB) meeting state document SQLite writes (`meeting_state_*_ms`)
    let meet_db = Database::open(tmp.path().join("perf_meeting.db")).expect("open meeting db");
    let meet_repo = Arc::new(MeetingsRepository::new(meet_db));
    let mut big_state = MeetingState::new("m_perf", "Large Performance Benchmark Meeting");
    big_state.rolling_summary = "Summary baseline. ".repeat(40);
    // Populate all 5 card lists so serialized state_json is ~739 KB (matching OpenWhisper's 739,068-byte benchmark doc)
    let filler = "Detailed architecture decision and supporting meeting evidence note. ".repeat(15);
    let mut dummy_segs = Vec::new();
    for card in [
        "user_notes",
        "decisions",
        "action_items",
        "key_points",
        "risks",
    ] {
        for i in 0..111 {
            ow_meeting::state::apply_single_op(
                &mut big_state,
                &mut dummy_segs,
                ActorType::Host,
                Some("host"),
                &json!({
                    "op": "add_item",
                    "card": card,
                    "text": format!("{card} #{i:04}: {filler}")
                }),
            );
        }
    }
    let approx_bytes = serde_json::to_string(&big_state).expect("ser").len();
    assert!(
        approx_bytes >= 650_000,
        "expected ~739KB meeting state doc, got {approx_bytes} bytes"
    );

    let store = MeetingStateStore::new(big_state, Some(Arc::clone(&meet_repo)));
    store
        .ensure_persisted(None, Some("parakeet-v3"))
        .expect("persist big state");
    store
        .append_segments(vec![StoredSegment {
            id: "sg_p1".to_owned(),
            seq: 1,
            start_s: 0.0,
            end_s: 2.0,
            text: "Benchmark segment".to_owned(),
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        }])
        .expect("append seg");

    let mut runtime_ms = Vec::with_capacity(25);
    for i in 0..25 {
        let t0 = Instant::now();
        store.update_runtime(|s| {
            s.finalization.detail = format!("Runtime tick {i}");
        });
        runtime_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let runtime_p50 = median_ms(&mut runtime_ms);

    let mut summary_ms = Vec::with_capacity(25);
    for i in 0..25 {
        let t0 = Instant::now();
        let res = store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({
                "op": "set_rolling_summary",
                "text": format!("Updated summary iteration {i}")
            })],
        );
        assert!(res[0].ok);
        summary_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let summary_p50 = median_ms(&mut summary_ms);

    let first_note_id = store.snapshot().cards["user_notes"][0].id.clone();
    let mut card_edit_ms = Vec::with_capacity(25);
    for i in 0..25 {
        let t0 = Instant::now();
        let res = store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({
                "op": "update_item",
                "id": first_note_id,
                "text": format!("Edited card #{i}")
            })],
        );
        assert!(res[0].ok);
        card_edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let card_edit_p50 = median_ms(&mut card_edit_ms);

    eprintln!(
        "[PERF] meeting_state ({approx_bytes} bytes): runtime_write p50 = {runtime_p50:.3} ms (baseline: 6.386 ms), summary_patch p50 = {summary_p50:.3} ms (baseline: 5.113 ms), card_edit p50 = {card_edit_p50:.3} ms (baseline: 5.638 ms)"
    );
    assert!(
        runtime_p50 < 40.0,
        "meeting_state_runtime_write_ms regressed badly: {runtime_p50:.3} ms"
    );
    assert!(
        summary_p50 < 40.0,
        "meeting_state_summary_patch_ms regressed badly: {summary_p50:.3} ms"
    );
    assert!(
        card_edit_p50 < 40.0,
        "meeting_state_card_edit_ms regressed badly: {card_edit_p50:.3} ms"
    );
}

/// Use the real dashboard routes, WebSocket and bundled page with simulated speech.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Playwright and Chromium"]
async fn browser_follows_late_audio_and_equal_length_replacement() {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let tmp = tempdir().unwrap();
    use ow_meeting::capture::MeetingAudioPort;
    let (mut dashboard, port, _speech) = dashboard_with_capture(tmp.path());
    let config = Arc::get_mut(&mut dashboard).unwrap();
    config.consent_gate = Arc::new(ScriptedConsentGate::always_approve_insights());
    config.insights_destination = Some(ConsentDestination::builtin_llm(
        "fixture",
        "Report fixture",
        "fixture",
        true,
    ));
    config.report_runner = Some(Arc::new(ow_meeting::intel::CustomReportRunner::external(
        |_| {},
    )));
    let hub = dashboard.hub.clone();
    let repo = dashboard.repo.clone();
    let engine = dashboard.engine.clone();
    for i in 0..55 {
        repo.create(ow_db::NewMeeting {
            id: Some(format!("past_{i:02}")),
            title: format!("Earlier review {i}"),
            status: Some("ended".into()),
            started_at: Some("2026-01-01T12:00:00Z".parse().unwrap()),
            ..Default::default()
        })
        .unwrap();
    }
    let started = engine
        .start(MeetingStartOptions {
            title: "Studio review".into(),
            spool_root: tmp.path().into(),
            external_notes: true,
            voice_commands_enabled: true,
            voice_wake_names: Some(vec!["cleo".into()]),
            ..Default::default()
        })
        .await
        .unwrap();
    engine.external_notes().unwrap().seen("Browser fixture");
    let store = engine.active_store().unwrap();
    let server = DashboardServer::start(DashboardServerConfig::default(), dashboard)
        .await
        .unwrap();
    let line = |i: usize| StoredSegment {
        id: format!("sg_{i}"),
        seq: 0,
        start_s: i as f64 * 2.,
        end_s: i as f64 * 2. + 1.,
        text: format!("Review item {i}"),
        channel: "loopback".into(),
        speaker_participant_id: None,
        speaker_label: None,
        speaker_pinned: false,
        speaker_source: "channel".into(),
    };
    store
        .append_segments((1..=550).map(line).collect())
        .unwrap();
    let ops = [
        json!({"op":"set_topic","text":"Mix review","evidence":["sg_1"]}),
        json!({"op":"add_item","card":"decisions","text":"Approve the revised mix","evidence":["sg_1"]}),
        json!({"op":"add_item","card":"risks","text":"Unverified draft only","evidence":["sg_2"]}),
        json!({"op":"add_item","card":"action_items","text":"Deliver the master","data":{"owner":"Morgan","deadline":"Friday"},"evidence":["sg_3"]}),
        json!({"op":"add_item","card":"timeline","text":"Mix decisions","data":{"start_s":1},"evidence":["sg_5"]}),
        json!({"op":"set_rolling_summary","text":"The team reviewed the final mix and agreed on the release.","evidence":["sg_1"]}),
    ];
    let results = store.apply(ActorType::Agent, None, &ops);
    assert!(results.iter().all(|r| r.ok), "{results:?}");
    let task = store.snapshot().cards["action_items"][0].clone();
    let review = store.apply(
        ActorType::System,
        None,
        &[json!({
            "op":"update_review","status":"ready","items":[{
                "id":"rv_due","item_id":task.id,"revision":task.revision,"field":"deadline",
                "prompt":"Check the deadline","score":0.3,"status":"open","evidence":task.evidence
            }]
        })],
    );
    assert!(review[0].ok);
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/parity/meeting_dashboard.cjs");
    let mut child = Command::new("node")
        .arg(script)
        .env(
            "OW_TEST_DASHBOARD",
            format!("http://{}/m/{}", server.local_addr(), started.host_token),
        )
        .env(
            "OW_TEST_GUEST",
            format!("http://{}/m/{}", server.local_addr(), started.guest_token),
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut steps = vec![];
    for message in BufReader::new(child.stdout.take().unwrap()).lines() {
        let message = message.unwrap();
        match message.as_str() {
            "loaded" => {
                store.append_segments(vec![line(551)]).unwrap();
            }
            "appended" => {
                store.append_segments(vec![line(0)]).unwrap();
            }
            "edited" => {
                let mut fresh: Vec<_> = (0..=551).map(line).collect();
                fresh[1].id = "sg_decision".into();
                fresh[1].text = "We approved the revised mix.".into();
                fresh[2] = line(552);
                fresh[0].id = "sg_final".into();
                fresh[0].text = "Final transcript".into();
                store.replace_segments(fresh).unwrap();
            }
            "replaced" => {
                let push = |channel: &str, text: &str, end: f64, done: bool| {
                    hub.broadcast_json(&json!({"type":"speech_preview","channel":channel,
                        "text":text,"start_s":1103.0,"end_s":end,"final":done}));
                };
                let mut health = port.health();
                health.mic_active = false;
                health.warning = health.gap_message(true, false, false);
                port.set_health(health);
                push("mic", "Can you hear the mix?", 1104.0, false);
                push("loopback", "Yes, the levels sound good.", 1105.0, false);
                push("loopback", "", 1104.0, true);
                push("mic", "Old caption", 1103.5, false);
                hub.broadcast_json(&json!({"type":"agent_activity","kind":"thinking",
                    "label":"Reviewing the discussion","ts":"2026-01-01T12:00:00Z"}));
                for seq in [10, 10, 9] {
                    hub.broadcast_json(
                        &json!({"type":"voice_feedback","seq":seq,"message":"Bookmark saved"}),
                    );
                }
            }
            "commit" => {
                for (text, done) in [("", true), ("Stale words", false)] {
                    hub.broadcast_json(&json!({"type":"speech_preview","channel":"mic",
                        "text":text,"start_s":1103.0,"end_s":1104.0,"final":done}));
                }
                let mut health = port.health();
                health.mic_active = true;
                health.mic_receiving = true;
                health.loopback_receiving = true;
                health.warning = None;
                health.mic_source_generation = 2;
                health.mic_signal_windows = 5;
                port.set_health(health);
                hub.broadcast_json(&json!({"type":"status","speech":{"overloaded":true}}));
            }
            "signal" => {
                let mut health = port.health();
                health.mic_signal_windows += 1;
                port.set_health(health);
            }
            "changed" => {
                let mut health = port.health();
                health.mic_source_generation += 1;
                health.mic_signal_windows += 1;
                port.set_health(health);
            }
            "report" => {
                let saved =
                    MeetingStateStore::open_from_db(repo.clone(), &store.snapshot().meeting_id)
                        .unwrap();
                let pending = saved.snapshot().custom_reports.pop().unwrap();
                assert_eq!(pending.status.as_str(), "running");
                assert_eq!(pending.request, "Write a handoff");
                ow_meeting::intel::reports::submit_external(
                    &saved,
                    &pending.id,
                    "",
                    "",
                    "# Handoff ready\n\nThe corrected date is Monday.",
                    None,
                )
                .unwrap();
            }
            _ => panic!("Unexpected browser message {message}"),
        }
        steps.push(message);
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(
        steps,
        [
            "loaded", "appended", "edited", "replaced", "commit", "signal", "changed", "report"
        ]
    );
    assert!(!engine.is_active());
    server.stop().await;
}

fn fake_dashboard(root: &std::path::Path) -> Arc<DashboardState> {
    dashboard_with_capture(root).0
}

fn dashboard_with_capture(
    root: &std::path::Path,
) -> (
    Arc<DashboardState>,
    Arc<FakeMeetingAudioPort>,
    Arc<FakeSpeechBackend>,
) {
    let port = Arc::new(FakeMeetingAudioPort::new());
    let speech = Arc::new(FakeSpeechBackend::ready());
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let gate = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![]));
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: repo.clone(),
        audio_port: port.clone(),
        asr_worker: Arc::new(MeetingAsrWorker::new(speech.clone(), Default::default())),
        diarizer: None,
        consent_gate: gate.clone(),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let hub = Arc::new(WsHub::new(engine.clone(), ""));
    let dashboard = Arc::new(DashboardState {
        engine,
        repo,
        hub,
        refinalize: Arc::new(RefinalizeCoordinator::new()),
        consent_gate: gate,
        spool_root: root.into(),
        dist_dir: None,
        base_url: std::sync::Mutex::new(String::new()),
        settings: AppSettings::default(),
        insights_destination: None,
        fast_judge: None,
        report_runner: None,
        rerun_core_factory: None,
        read_sources: None,
        controls: None,
        fallback_tokens: Some(TokenPair {
            host: "archive_host".into(),
            guest: "archive_guest".into(),
        }),
    });
    (dashboard, port, speech)
}

#[tokio::test]
async fn dashboard_pages_by_time_and_id_and_searches_beyond_the_first_thousand() {
    use base64::Engine as _;
    let tmp = tempdir().unwrap();
    let dashboard = fake_dashboard(tmp.path());
    let repo = dashboard.repo.clone();
    let app = build_router(dashboard);
    let insert = |i: usize| {
        repo.create(ow_db::NewMeeting {
            id: Some(format!("m_{i:04}")),
            title: format!("Sync {i}"),
            status: Some("ended".into()),
            started_at: Some("2026-01-01T12:00:00Z".parse().unwrap()),
            state_json: if i == 2 {
                Some("{corrupt".to_owned())
            } else {
                None
            },
            ..Default::default()
        })
        .unwrap();
    };
    for i in 0..=1001 {
        insert(i);
    }
    let store = MeetingStateStore::open_from_db(repo.clone(), "m_0000").unwrap();
    let edit = json!({"op":"add_item","card":"decisions","text":"Approve the mix"});
    assert!(store.apply(ActorType::Host, None, &[edit])[0].ok);
    store
        .append_segments(vec![StoredSegment {
            id: "needle".into(),
            text: "Rate 50%_today".into(),
            channel: "me".into(),
            seq: 0,
            start_s: 1.0,
            end_s: 2.0,
            speaker_label: None,
            speaker_participant_id: None,
            speaker_pinned: false,
            speaker_source: "channel".into(),
        }])
        .unwrap();
    let request = |query: &str| {
        Request::get(format!("/api/meetings?token=archive_host&{query}"))
            .body(Body::empty())
            .unwrap()
    };
    let get = |query: String| send_http(&app, request(&query));
    let (code, first, _) = get("".into()).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(first["meetings"].as_array().unwrap().len(), 50);
    let cursor = first["next_cursor"].as_str().unwrap();
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&key).unwrap(),
        json!(["2026-01-01T12:00:00+00:00", "m_0952"])
    );
    insert(1002);
    let (_, second, _) = get(format!("cursor={cursor}&limit=1")).await;
    assert_eq!(second["meetings"][0]["id"], "m_0951");
    let (_, hits, _) = get("q=50%25_today".into()).await;
    assert_eq!(hits["meetings"].as_array().unwrap().len(), 1);
    assert_eq!(hits["meetings"][0]["digest"]["decisions"], 1);
    assert_eq!(hits["meetings"][0]["id"], "m_0000");
    assert_eq!(get("q=50%25Xtoday".into()).await.1["meetings"], json!([]));
    assert_eq!(
        get("since=2026-01-02".into()).await.1["meetings"],
        json!([])
    );
    let mut next = String::new();
    for n in 0..=10 {
        let (_, page, _) = get(format!("cursor={next}&has_decisions=true&limit=100")).await;
        if n == 10 {
            assert_eq!(page["meetings"][0]["id"], "m_0000");
            assert!(page["next_cursor"].is_null());
        } else {
            assert_eq!(page["meetings"], json!([]));
            next = page["next_cursor"].as_str().unwrap().into();
        }
    }
    for bad in ["!".to_owned(), "W10".into(), "a".repeat(1025)] {
        assert_eq!(
            get(format!("cursor={bad}")).await.0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn live_captions_reconnect_and_clear_without_writing_temporary_words() {
    use ow_engine::{CancellationToken, Transcript, TranscriptSegment};
    use ow_meeting::capture::{AudioChannel, AudioFrame};
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
    async fn receive(
        ws: &mut WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
        kind: &str,
    ) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let v: Value = serde_json::from_str(&msg).unwrap();
                if v["type"] == kind {
                    return v;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Missing {kind}"))
    }
    let tmp = tempdir().unwrap();
    let (dashboard, port, speech) = dashboard_with_capture(tmp.path());
    let engine = dashboard.engine.clone();
    let cancel = CancellationToken::none();
    let started = engine
        .start_capturing(
            MeetingStartOptions {
                spool_root: tmp.path().into(),
                redecode_at_end: false,
                ..Default::default()
            },
            cancel.clone(),
        )
        .await
        .unwrap();
    let store = engine.active_store().unwrap();
    let server = DashboardServer::start(DashboardServerConfig::default(), dashboard)
        .await
        .unwrap();
    let addr = server.local_addr();
    let (mut host, _) = connect_async(format!("ws://{addr}/ws?token={}", started.host_token))
        .await
        .unwrap();
    let hello = receive(&mut host, "hello").await;
    assert_eq!(hello["speech_previews"], json!([]));
    assert_eq!(hello["status"]["speech"]["outstanding"], 0);
    use ow_meeting::capture::MeetingAudioPort;
    assert_eq!(hello["status"]["capture"]["mic_available"], true);
    assert!(!hello["status"]["capture"].to_string().contains("Fake"));
    assert!(engine.capture_status("other").is_none());
    let normal = port.health();
    let mut disconnected = normal.clone();
    disconnected.mic_active = false;
    disconnected.warning = disconnected.gap_message(true, false, false);
    port.set_health(disconnected);
    let status = receive(&mut host, "status").await;
    assert_eq!(status["capture"]["message"], "Microphone unavailable");
    assert_eq!(status["capture"]["mic_available"], false);
    port.set_health(normal);
    let status = receive(&mut host, "status").await;
    assert_eq!(status["capture"]["message"], "");
    assert_eq!(status["capture"]["mic_available"], true);
    let send = |start: usize, seconds: usize| {
        assert!(port.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            start_s: start as f64,
            end_s: (start + seconds) as f64,
            samples_16k: vec![0.2; 16000 * seconds]
        }))
    };
    speech.push_response(Ok(Transcript {
        text: "Planning a trip".into(),
        ..Default::default()
    }));
    send(0, 1);
    let draft = receive(&mut host, "speech_preview").await;
    assert_eq!(draft["text"], "Planning a trip");
    assert_eq!(draft["final"], false);
    assert_eq!(draft["channel"], "mic");
    assert!(store.segments().is_empty());

    // A late guest sees the current draft, with no extra inference.
    let (mut guest, _) = connect_async(format!(
        "ws://{addr}/ws?token={}&name=Sam&guest_id=g_1",
        started.guest_token
    ))
    .await
    .unwrap();
    let hello = receive(&mut guest, "hello").await;
    assert_eq!(hello["speech_previews"][0]["text"], draft["text"]);
    assert_eq!(hello["segments"], json!([]));
    assert!(hello.get("agent_activity").is_none());
    let feedback =
        json!({"op":"voice_feedback","feedback":{"message":"Bookmark saved","phase":"saved"}});
    assert!(store.apply(ActorType::System, None, &[feedback])[0].ok);
    let fb = receive(&mut guest, "voice_feedback").await;
    assert_eq!(fb["message"], "Bookmark saved");
    assert!(fb["seq"].as_u64().is_some());
    speech.push_response(Ok(Transcript {
        text: "Planning a trip tomorrow".into(),
        segments: vec![TranscriptSegment {
            start_s: 0.0,
            end_s: 3.0,
            text: "Planning a trip tomorrow".into(),
        }],
        ..Default::default()
    }));
    send(1, 2);
    for ws in [&mut host, &mut guest] {
        let done = receive(ws, "speech_preview").await;
        assert_eq!(done["final"], true);
        assert_eq!(done["text"], "");
        assert_eq!(done["end_s"], 3.0);
    }
    assert_eq!(speech.transcribe_calls(), 2);
    assert_eq!(store.segments().len(), 1);
    assert_eq!(store.segments()[0].text, "Planning a trip tomorrow");
    engine.pause().unwrap();
    assert_eq!(receive(&mut host, "status").await["status"], "paused");
    engine.resume().unwrap();
    assert_eq!(receive(&mut host, "status").await["status"], "active");
    engine.end(&cancel).await.unwrap();
    assert!(engine.subscribe_captions(&started.meeting_id).is_none());
    server.stop().await;
}
