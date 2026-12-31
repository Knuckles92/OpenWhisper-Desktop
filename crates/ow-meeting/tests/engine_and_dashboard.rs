use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use ow_ai::llm::client::{MockLlmClient, TextLlmClient};
use ow_ai::llm::profiles::builtin_profile;
use ow_ai::llm::protocol::{LlmUsage, TextResult, ToolCall, ToolFunction};
use ow_core::{AppSettings, MeetingState as LifecycleState};
use ow_db::{Database, MeetingsRepository};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
use ow_engine::{CancellationToken, TARGET_SAMPLE_RATE, Transcript, TranscriptSegment};
use ow_meeting::agent::{MeetingAgentCore, NativeAgentConfig, NativeAgentCore, PassBudgets};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
use ow_meeting::capture::{AudioChannel, AudioFrame, FakeMeetingAudioPort};
use ow_meeting::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, ScriptedConsentGate,
};
use ow_meeting::diarize::{FakeSpeakerEmbedder, OnlineDiarizer};
use ow_meeting::engine::{
    AgentCoreFactory, INSIGHTS_APPROVAL_REQUIRED_MSG, MeetingEngine, MeetingEngineDeps,
    MeetingStartOptions,
};
use ow_meeting::intel::CustomReportRunner;
use ow_meeting::refinalize::{FINALIZATION_BUSY_MSG, RefinalizeCoordinator};
use ow_meeting::web::{
    DashboardServer, DashboardServerConfig, DashboardState, WsHub, build_router,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

fn tone(freq_hz: f32) -> Vec<f32> {
    (0..TARGET_SAMPLE_RATE as usize)
        .map(|i| {
            0.2 * (2.0 * std::f32::consts::PI * freq_hz * i as f32 / TARGET_SAMPLE_RATE as f32)
                .sin()
        })
        .collect()
}

fn make_mock_core_factory(llm: Arc<MockLlmClient>) -> AgentCoreFactory {
    Arc::new(move |_dest: &ConsentDestination| {
        let profile = builtin_profile("openai").expect("openai");
        let core: Arc<dyn MeetingAgentCore> = Arc::new(NativeAgentCore::new(
            Arc::clone(&llm) as Arc<dyn TextLlmClient>,
            NativeAgentConfig {
                profile,
                api_key: "sk-test".to_owned(),
                model: "gpt-4o-mini".to_owned(),
                reasoning_level: None,
                budgets: PassBudgets::default(),
            },
        ));
        Ok(core)
    })
}

async fn send_req(app: axum::Router, req: Request<Body>) -> (StatusCode, Value, String) {
    let resp = app.oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let val = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, val, text)
}

#[tokio::test]
async fn engine_lifecycle_per_meeting_consent_mid_meeting_watermark_and_refinalize() {
    let tmp = tempdir().expect("tmp");
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let audio = Arc::new(FakeMeetingAudioPort::new());
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    let asr = Arc::new(MeetingAsrWorker::new(
        Arc::clone(&speech) as Arc<dyn SpeechBackend>,
        MeetingAsrConfig {
            preview_enabled: false,
            ..Default::default()
        },
    ));
    let diarizer = Arc::new(OnlineDiarizer::new(Arc::new(FakeSpeakerEmbedder::new())));

    // Script consent: Meeting 1 approved, Meeting 2 declined, mid-meeting enable approved!
    let consent_gate = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![
        ConsentDecision::Approved,
        ConsentDecision::declined("AI insights stay off"),
        ConsentDecision::Approved,
    ]));

    let mock_llm = Arc::new(MockLlmClient::new());
    // Final consolidation reply for meeting 1
    mock_llm.push_stream(
        vec![],
        Ok(TextResult {
            text: "Final report done.".to_owned(),
            tool_calls: vec![],
            assistant_message: json!({ "role": "assistant", "content": "Final report done." }),
            usage: Some(LlmUsage {
                prompt_tokens: 40,
                completion_tokens: 10,
                total_tokens: 50,
                requests: 1,
            }),
            finish_reason: "stop".to_owned(),
        }),
    );
    // Checkpoint reply after mid-meeting enable in meeting 2
    mock_llm.push_stream(
        vec![],
        Ok(TextResult {
            text: "Noted post-consent point.".to_owned(),
            tool_calls: vec![ToolCall {
                id: "c_m2".to_owned(),
                function: ToolFunction {
                    name: "patch_state".to_owned(),
                    arguments: json!({
                        "ops": [{
                            "op": "set_rolling_summary",
                            "text": "Post-consent summary only.",
                            "evidence": ["sg_placeholder"]
                        }]
                    })
                    .to_string(),
                },
            }],
            assistant_message: json!({ "role": "assistant", "content": "" }),
            usage: None,
            finish_reason: "tool_calls".to_owned(),
        }),
    );
    mock_llm.push_stream(
        vec![],
        Ok(TextResult {
            text: "Done.".to_owned(),
            tool_calls: vec![],
            assistant_message: json!({ "role": "assistant", "content": "Done." }),
            usage: None,
            finish_reason: "stop".to_owned(),
        }),
    );

    let dest = ConsentDestination::builtin_llm("openrouter", "OpenRouter", "openrouter/free", true);

    let engine = MeetingEngine::new(MeetingEngineDeps {
        repo: Arc::clone(&repo),
        audio_port: audio,
        asr_worker: asr,
        diarizer: Some(diarizer),
        consent_gate: Arc::clone(&consent_gate) as Arc<dyn ow_meeting::MeetingConsentGate>,
        core_factory: Some(make_mock_core_factory(Arc::clone(&mock_llm))),
        read_sources: None,
        fast_judge: None,
    });

    // Meeting 1: asks consent -> approved
    let m1 = engine
        .start(MeetingStartOptions {
            title: "Meeting One".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            request_ai_insights: true,
            insights_destination: Some(dest.clone()),
            polish_at_end: false,
            ..Default::default()
        })
        .await
        .expect("start m1");
    assert!(m1.cloud_enabled);
    assert_eq!(engine.lifecycle_state(), LifecycleState::Active);

    speech.push_response(Ok(Transcript {
        text: "First meeting hello.".to_owned(),
        words: vec![],
        segments: vec![TranscriptSegment {
            text: "First meeting hello.".to_owned(),
            start_s: 0.0,
            end_s: 1.0,
        }],
        audio_processed_s: 1.0,
    }));
    engine
        .ingest_frame(
            &AudioFrame {
                channel: AudioChannel::Me,
                samples_16k: tone(440.0),
                start_s: 0.0,
                end_s: 1.0,
            },
            &CancellationToken::none(),
        )
        .await
        .expect("ingest m1");

    engine.pause().expect("pause");
    assert_eq!(engine.lifecycle_state(), LifecycleState::Paused);
    engine.resume().expect("resume");
    assert_eq!(engine.lifecycle_state(), LifecycleState::Active);

    let end1 = engine
        .end(&CancellationToken::none())
        .await
        .expect("end m1");
    assert_eq!(end1.finalization.status, "complete");
    assert_eq!(engine.lifecycle_state(), LifecycleState::Ended);

    // Meeting 2: MUST ask consent AGAIN (never stored across meetings!), declined -> transcript-only!
    let m2 = engine
        .start(MeetingStartOptions {
            title: "Meeting Two".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            request_ai_insights: true,
            insights_destination: Some(dest.clone()),
            polish_at_end: false,
            ..Default::default()
        })
        .await
        .expect("start m2");
    assert!(!m2.cloud_enabled);
    assert_eq!(consent_gate.insights_requests().len(), 2);

    // Segment spoken while AI insights are OFF
    speech.push_response(Ok(Transcript {
        text: "Private off-the-record segment.".to_owned(),
        words: vec![],
        segments: vec![TranscriptSegment {
            text: "Private off-the-record segment.".to_owned(),
            start_s: 0.0,
            end_s: 1.0,
        }],
        audio_processed_s: 1.0,
    }));
    engine
        .ingest_frame(
            &AudioFrame {
                channel: AudioChannel::Me,
                samples_16k: tone(440.0),
                start_s: 0.0,
                end_s: 1.0,
            },
            &CancellationToken::none(),
        )
        .await
        .expect("ingest pre-consent");

    // Bare set_cloud_enabled(true) MUST be refused (`a24-insights-on-after-approval`)
    let err = engine.set_cloud_enabled(true).unwrap_err();
    assert!(err.to_string().contains(INSIGHTS_APPROVAL_REQUIRED_MSG));

    // Mid-meeting enable asks fresh consent and seeds watermark forward-only!
    let watermark = engine
        .enable_live_intelligence(dest.clone(), false)
        .await
        .expect("mid-meeting enable");
    assert_eq!(watermark, 1);
    assert_eq!(consent_gate.insights_requests().len(), 3);
    assert_eq!(
        consent_gate.insights_requests()[2].purpose,
        ConsentPurpose::EnableLiveInsightsMidMeeting
    );

    // Checkpoint right now has ZERO pending segments because watermark advanced past seq 1!
    let ran_empty = engine
        .run_live_checkpoint()
        .await
        .expect("empty checkpoint");
    assert!(!ran_empty);

    // Turn off insights cleanly
    engine.set_cloud_enabled(false).expect("opt out");
    assert!(!engine.active_store().unwrap().snapshot().cloud_enabled);

    let _ = engine
        .end(&CancellationToken::none())
        .await
        .expect("end m2");

    // Refinalize busy refusal & speaker pass never uploading
    let coord = RefinalizeCoordinator::new();
    let _claim = coord.claim(&m1.meeting_id).expect("claim");
    let busy_err = coord.claim(&m1.meeting_id).err().expect("must be busy");
    assert!(busy_err.to_string().contains(FINALIZATION_BUSY_MSG));
    drop(_claim);

    let spk_err = coord
        .rerun_speakers(&AppSettings::default(), &m1.meeting_id, true)
        .unwrap_err();
    assert!(
        spk_err
            .to_string()
            .contains("Speaker identification is not set to OpenAI.")
    );
}

#[tokio::test]
async fn dashboard_rest_routes_and_live_websocket_contract() {
    let tmp = tempdir().expect("tmp");
    let dist_dir = tmp.path().join("dist");
    std::fs::create_dir_all(dist_dir.join("assets")).expect("assets");
    std::fs::write(dist_dir.join("index.html"), "<html>RustyWhisper</html>").expect("index");
    std::fs::write(dist_dir.join("assets").join("app.js"), "console.log('ok');").expect("js");

    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let audio = Arc::new(FakeMeetingAudioPort::new());
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    let asr = Arc::new(MeetingAsrWorker::new(
        Arc::clone(&speech) as Arc<dyn SpeechBackend>,
        MeetingAsrConfig::default(),
    ));

    // Consent gate: deny browser cloud toggle first, then approve browser custom report!
    let consent_gate = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![
        ConsentDecision::declined("Desktop user declined browser AI request."),
        ConsentDecision::Approved,
    ]));

    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_completion(Ok(TextResult {
        text: "# Executive Brief\n\nAll systems go.".to_owned(),
        tool_calls: vec![],
        assistant_message: json!({ "role": "assistant", "content": "# Executive Brief\n\nAll systems go." }),
        usage: None,
        finish_reason: "stop".to_owned(),
    }));

    let dest = ConsentDestination::builtin_llm("openrouter", "OpenRouter", "openrouter/free", true);

    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: Arc::clone(&repo),
        audio_port: audio,
        asr_worker: asr,
        diarizer: None,
        consent_gate: Arc::clone(&consent_gate) as Arc<dyn ow_meeting::MeetingConsentGate>,
        core_factory: Some(make_mock_core_factory(Arc::clone(&mock_llm))),
        read_sources: None,
        fast_judge: None,
    }));

    let started = engine
        .start(MeetingStartOptions {
            title: "Dashboard Live".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            ..Default::default()
        })
        .await
        .expect("start");
    let host = started.host_token.clone();
    let guest = started.guest_token.clone();
    let mid = started.meeting_id.clone();

    let hub = Arc::new(WsHub::new(Arc::clone(&engine), "http://127.0.0.1"));
    let report_runner = Arc::new(CustomReportRunner::new(
        Arc::clone(&mock_llm) as Arc<dyn ow_ai::llm::client::TextLlmClient>,
        builtin_profile("openai").expect("openai"),
        "sk-test",
        "gpt-4o-mini",
    ));

    let dash_state = Arc::new(DashboardState {
        engine: Arc::clone(&engine),
        repo: Arc::clone(&repo),
        hub: Arc::clone(&hub),
        refinalize: Arc::new(RefinalizeCoordinator::new()),
        consent_gate: Arc::clone(&consent_gate) as Arc<dyn ow_meeting::MeetingConsentGate>,
        spool_root: tmp.path().to_path_buf(),
        dist_dir: Some(dist_dir),
        base_url: std::sync::Mutex::new("http://127.0.0.1".to_owned()),
        settings: AppSettings::default(),
        insights_destination: Some(dest),
        fast_judge: None,
        report_runner: Some(report_runner),
        rerun_core_factory: None,
        read_sources: None,
        controls: None,
        fallback_tokens: None,
    });

    // 1. REST tests via tower::ServiceExt::oneshot
    let app = build_router(Arc::clone(&dash_state));

    // Page & static assets & disabled /docs
    let (st, _, html) = send_req(
        app.clone(),
        Request::get(format!("/m/{host}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("RustyWhisper"));

    let (st, _, _) = send_req(
        app.clone(),
        Request::get("/m/not-a-token").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _, _) = send_req(
        app.clone(),
        Request::get("/docs").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Last token query param wins (FastAPI parity!)
    let (st, val, _) = send_req(
        app.clone(),
        Request::get(format!("/api/session?token=wrong&token={guest}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["role"], "guest");
    assert!(val["guest_url"].is_null());

    // Strict limit validation rejects underscores & floats
    for bad in ["abc", "0", "1_0", "2.0", ""] {
        let (st, _, _) = send_req(
            app.clone(),
            Request::get(format!("/api/transcript?token={host}&limit={bad}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "limit={bad} should be 400");
    }

    // Browser cloud opt-in asks fresh desktop approval (`a30-dashboard-fresh-approval`); declined -> 403
    let (st, _, _) = send_req(
        app.clone(),
        Request::post(format!("/api/meeting/cloud?token={host}"))
            .body(Body::from(r#"{"enabled": true}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(consent_gate.insights_requests()[0].from_dashboard);

    // Browser custom report asks fresh desktop approval; approved -> ready -> download -> delete
    let (st, rep, _) = send_req(
        app.clone(),
        Request::post(format!("/api/meetings/{mid}/reports?token={host}"))
            .body(Body::from(r#"{"request": "Write an executive summary"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rid = rep["report_id"].as_str().unwrap().to_owned();
    assert_eq!(rep["title"], "Executive Brief");

    let (st, _, md) = send_req(
        app.clone(),
        Request::get(format!(
            "/api/meetings/{mid}/reports/{rid}/download?token={host}"
        ))
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(md.contains("All systems go."));

    // Review route rejects invalid op with 400 and refuses start without local judge with 409
    let (st, _, _) = send_req(
        app.clone(),
        Request::post(format!("/api/meetings/{mid}/review?token={host}"))
            .body(Body::from(r#"{"op": "nope"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, _) = send_req(
        app.clone(),
        Request::post(format!("/api/meetings/{mid}/review?token={host}"))
            .body(Body::from(r#"{"op": "start"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // The same host-only downloads serve the active and archived dashboards.
    for fmt in ["txt", "md", "json"] {
        let (status, _, _) = send_req(
            app.clone(),
            Request::get(format!("/api/export/{fmt}?token={guest}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let response = app
            .clone()
            .oneshot(
                Request::get(format!("/api/export/{fmt}?token={host}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .contains("attachment;")
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let text = std::str::from_utf8(&body).unwrap();
        assert!(!text.contains(&host) && !text.contains(&guest));
        if fmt == "json" {
            let data: Value = serde_json::from_str(text).unwrap();
            assert_eq!(data["format_version"], 1);
            assert_eq!(data["meeting"]["id"], mid);
            assert_eq!(data["meeting"]["state_seq"], data["state"]["seq"]);
        } else if fmt == "md" {
            assert!(text.contains("All systems go."));
            assert!(text.contains("> Requested: Write an executive summary"));
        }
    }

    // Unsupported export format returns 400
    let (st, _, _) = send_req(
        app.clone(),
        Request::get(format!("/api/export/pdf?token={host}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Deleting active meeting returns 409; respeakers on active meeting returns 409
    let (st, _, _) = send_req(
        app.clone(),
        Request::delete(format!("/api/meetings/{mid}?token={host}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _, _) = send_req(
        app.clone(),
        Request::post(format!("/api/meetings/{mid}/respeakers?token={host}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Audio Range playback (206 Partial Content and 416 Range Not Satisfiable)
    let wav_path = tmp.path().join(&mid).join("session_loopback.wav");
    ow_meeting::capture::write_wav_pcm16(&wav_path, &tone(300.0), TARGET_SAMPLE_RATE).expect("wav");
    let resp_206 = app
        .clone()
        .oneshot(
            Request::get(format!("/api/meetings/{mid}/audio?token={host}"))
                .header("range", "bytes=0-43")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("range 206");
    assert_eq!(resp_206.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp_206
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .len(),
        44
    );

    let resp_416 = app
        .clone()
        .oneshot(
            Request::get(format!("/api/meetings/{mid}/audio?token={host}"))
                .header("range", "bytes=99999999-99999999")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("range 416");
    assert_eq!(resp_416.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // 2. Real loopback WebSocket contract test via tokio-tungstenite!
    let server = DashboardServer::start(DashboardServerConfig::default(), Arc::clone(&dash_state))
        .await
        .expect("start loopback server");
    let addr = server.local_addr();

    // Invalid token -> close 4401
    let (mut bad_ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token=nope"))
        .await
        .expect("connect bad");
    if let Some(Ok(WsMessage::Close(Some(frame)))) = bad_ws.next().await {
        assert_eq!(u16::from(frame.code), 4401);
    } else {
        panic!("expected close frame 4401");
    }

    // Missing guest name -> close 4400
    let (mut noname_ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token={guest}"))
            .await
            .expect("connect noname");
    if let Some(Ok(WsMessage::Close(Some(frame)))) = noname_ws.next().await {
        assert_eq!(u16::from(frame.code), 4400);
    } else {
        panic!("expected close frame 4400");
    }

    // Host connects and receives `hello`
    let (mut host_ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token={host}"))
        .await
        .expect("connect host");
    let hello_msg = host_ws.next().await.unwrap().unwrap().into_text().unwrap();
    let hello_json: Value = serde_json::from_str(&hello_msg).unwrap();
    assert_eq!(hello_json["type"], "hello");
    assert_eq!(hello_json["role"], "host");
    assert!(hello_json["guest_url"].as_str().unwrap().contains(&guest));

    // Guest connects with name & guest_id
    let (mut guest_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws?token={guest}&name=Sam&guest_id=g_1"
    ))
    .await
    .expect("connect guest");
    let g_hello = guest_ws.next().await.unwrap().unwrap().into_text().unwrap();
    let g_json: Value = serde_json::from_str(&g_hello).unwrap();
    assert_eq!(g_json["type"], "hello");
    assert_eq!(g_json["role"], "guest");

    // Duplicate guest_id with different name -> close 4409
    let (mut trudy_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws?token={guest}&name=Trudy&guest_id=g_1"
    ))
    .await
    .expect("connect trudy");
    if let Some(Ok(WsMessage::Close(Some(frame)))) = trudy_ws.next().await {
        assert_eq!(u16::from(frame.code), 4409);
    } else {
        panic!("expected close frame 4409");
    }

    // Guest ping -> pong, guest user_notes -> ok, guest set_title -> rejected
    guest_ws
        .send(WsMessage::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    let mut saw_pong = false;
    for _ in 0..4 {
        let txt = guest_ws.next().await.unwrap().unwrap().into_text().unwrap();
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] == "pong" {
            saw_pong = true;
            break;
        }
    }
    assert!(saw_pong);

    guest_ws
        .send(WsMessage::Text(
            json!({
                "type": "action",
                "client_action_id": "ca_1",
                "op": { "op": "set_title", "text": "Guest hijack" }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let mut saw_reject = false;
    for _ in 0..4 {
        let txt = guest_ws.next().await.unwrap().unwrap().into_text().unwrap();
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v["type"] == "action_result" && v["client_action_id"] == "ca_1" {
            assert_eq!(v["ok"], false);
            saw_reject = true;
            break;
        }
    }
    assert!(saw_reject);

    server.stop().await;
}
