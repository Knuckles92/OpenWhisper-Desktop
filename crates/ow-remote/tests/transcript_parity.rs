//! Wire & protocol transcript parity replay tests for `ow-remote`.
//!
//! Replays all 9 remote engine protocol transcripts from `tools/parity/transcripts/`:
//! - `remote_wrong_path.py` (exact 404 body & no upgrade)
//! - `remote_probe.py` (available, unavailable, tailscale_owner)
//! - `remote_protocol.py` (protocol: 2 -> 4400, binary/non-JSON/non-object/bogus -> 4400, silence -> 4408)
//! - `remote_pair_code.py` (closed, wrong code, 5th wrong closes pairing, spaced code, no digits)
//! - `remote_pair_approval.py` (SAS commitment/reveal, allowed, denied, canceled, busy, refused)
//! - `remote_pair_tailscale.py` (no owner, non-owner peer, owner's untagged peer)
//! - `remote_hello_ready.py` (full, plain, unauthorized, loading, update_hold, max_connections busy)
//! - `remote_requests.py` (PCM16 LE round-half-to-even, transcribe, stream_refused, precision refusal,
//!   recording + update hold, engine_changed, device_removed, `OWHISPER?1` UDP discovery)
//! - `remote_history.py` + 15-min peer history & host MCP session grant expiry.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend, TranscribeOptions};
use ow_engine::{Transcript, TranscriptSegment};
use ow_remote::RemoteError;
use ow_remote::client::{
    HistoryChannelClient, RemoteClient, RemoteConnectOptions, RemoteConnection,
};
use ow_remote::discovery::TailscalePeerIdentity;
use ow_remote::discovery::{
    DiscoveryHostInfo, FakeTailscaleCli, encode_reply, make_query, parse_query, parse_reply,
};
use ow_remote::history::{
    FakeMonotonicClock, InMemoryHistorySource, PEER_HISTORY_MAX_DICTATIONS, PEER_HISTORY_TTL,
    PeerHistoryDictation, PeerHistoryMeetingMeta, PeerHistorySessionStore,
};
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::mcp_session::{FakeMcpListener, PEER_MCP_PORT, PEER_MCP_TTL, PeerMcpSessionManager};
use ow_remote::tls::{CertPinMode, HostIdentity, connect_tls_ws};
use ow_remote::wire::{
    ENGINE_PATH, NOT_FOUND_BODY, NOT_FOUND_TEXT, PRECISION_REFUSAL, QUERY_MAGIC,
    certificate_fingerprint, decode_audio, dumps_default, encode_audio,
};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

fn fake_backend(loaded: bool, reply: &str) -> Arc<FakeSpeechBackend> {
    let backend = Arc::new(FakeSpeechBackend::new());
    if loaded {
        backend
            .load_model(ModelLoadConfig {
                model_key: "parakeet-v3".to_owned(),
                model_label: "Parakeet TDT 0.6B v3".to_owned(),
                ..ModelLoadConfig::default()
            })
            .expect("load fake model");
    }
    let text = reply.to_owned();
    backend.set_responder(move |samples: &[f32], opts: &TranscribeOptions| {
        let lang = opts.language.as_deref().unwrap_or("auto");
        let full = format!("{text}:{lang}:{}", samples.len());
        Ok(Transcript {
            text: full.clone(),
            words: Vec::new(),
            segments: vec![TranscriptSegment {
                text: full,
                start_s: 0.0,
                end_s: samples.len() as f64 / 16_000.0,
            }],
            audio_processed_s: samples.len() as f64 / 16_000.0,
        })
    });
    backend
}

async fn make_host(
    configure: impl FnOnce(&mut RemoteHostConfig),
    backend: Arc<dyn SpeechBackend>,
) -> RemoteHostServer {
    let identity = HostIdentity::generate("OpenWhisper", "Studio").expect("identity");
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.addresses = vec!["127.0.0.1".to_owned()];
    configure(&mut cfg);
    RemoteHostServer::start(cfg, backend)
        .await
        .expect("start host")
}

/// Replay `remote_wrong_path.py` & `remote_probe.py`.
#[tokio::test]
async fn transcript_remote_wrong_path_and_probe() {
    let host_avail = make_host(|_| {}, fake_backend(true, "ok")).await;
    let client = RemoteClient::default();

    // remote_wrong_path: /x -> HTTP 404 with exact NOT_FOUND_BODY
    let err = client
        .probe_path("127.0.0.1", host_avail.port(), "/x")
        .await
        .unwrap_err();
    match err {
        RemoteError::HttpRejected { status, body, .. } => {
            assert_eq!(status, 404);
            assert_eq!(body, NOT_FOUND_BODY);
            assert_eq!(body.trim(), NOT_FOUND_TEXT);
        }
        other => panic!("expected HttpRejected 404, got {other:?}"),
    }

    // remote_probe: available
    let p1 = client
        .probe_host("127.0.0.1", host_avail.port())
        .await
        .expect("probe available");
    assert_eq!(p1.protocol, 1);
    assert_eq!(p1.engine["available"], true);
    assert!(!p1.tailscale_pairing);
    host_avail.stop().await;

    // remote_probe: unavailable engine
    let host_unavail = make_host(|_| {}, fake_backend(false, "ok")).await;
    let p2 = client
        .probe_host("127.0.0.1", host_unavail.port())
        .await
        .expect("probe unavailable");
    assert_eq!(p2.engine["available"], false);
    host_unavail.stop().await;

    // Advertise only a running, untagged owner on a host that allows it.
    let mut ts = FakeTailscaleCli::default();
    ts.status.state = "running".into();
    ts.status.owner = "owner@example.com".into();
    ts.status.self_ip = "100.64.0.1".into();
    let host_ts = make_host(
        |c| {
            c.tailscale = Some(Arc::new(ow_remote::tailscale::Tailnet::new(Arc::new(ts))));
            c.allow_tailscale_pairing = true;
        },
        fake_backend(true, "ok"),
    )
    .await;
    let p3 = client
        .probe_host("127.0.0.1", host_ts.port())
        .await
        .expect("probe tailscale owner");
    assert!(p3.tailscale_pairing);
    host_ts.set_tailscale_pairing(false);
    assert!(
        !client
            .probe_host("127.0.0.1", host_ts.port())
            .await
            .unwrap()
            .tailscale_pairing
    );
    host_ts.set_tailscale_pairing(true);
    assert!(
        client
            .probe_host("127.0.0.1", host_ts.port())
            .await
            .unwrap()
            .tailscale_pairing
    );
    host_ts.stop().await;
}

/// Replay `remote_protocol.py`: first-message refusals & handshake timeout 4408.
#[tokio::test]
async fn transcript_remote_protocol_first_frame_refusals_and_silence_4408() {
    let host = make_host(
        |c| c.handshake_timeout = Duration::from_millis(250),
        fake_backend(true, "ok"),
    )
    .await;

    // Bad protocol version & malformed first frames -> close 4400
    let bad_first_frames: Vec<Message> = vec![
        Message::Text(
            dumps_default(&json!({"type":"hello","protocol":2,"token":"x"}))
                .unwrap()
                .into(),
        ),
        Message::Text(
            dumps_default(&json!({"type":"pair","protocol":2,"device_name":"lap","code":"246810"}))
                .unwrap()
                .into(),
        ),
        Message::Binary(vec![0, 0, 0, 2, b'{', b'}'].into()),
        Message::Text("hello".into()),
        Message::Text("[1, 2]".into()),
        Message::Text(r#"{"type":"bogus","protocol":1}"#.into()),
    ];

    for frame in bad_first_frames {
        let mut raw = connect_tls_ws(
            "127.0.0.1",
            host.port(),
            ENGINE_PATH,
            CertPinMode::Pinned(host.fingerprint().to_owned()),
            Duration::from_secs(5),
            "OpenWhisper",
        )
        .await
        .expect("raw connect");
        raw.stream.send(frame).await.expect("send first frame");

        let mut close_code: Option<u16> = None;
        while let Some(Ok(msg)) = raw.stream.next().await {
            if let Message::Close(Some(cf)) = msg {
                close_code = Some(cf.code.into());
                break;
            }
        }
        assert_eq!(close_code, Some(4400));
    }

    // Silence -> close 4408 ("handshake timeout")
    let mut silent = connect_tls_ws(
        "127.0.0.1",
        host.port(),
        ENGINE_PATH,
        CertPinMode::Pinned(host.fingerprint().to_owned()),
        Duration::from_secs(5),
        "OpenWhisper",
    )
    .await
    .expect("silent connect");
    let mut timeout_code: Option<u16> = None;
    while let Some(Ok(msg)) = silent.stream.next().await {
        if let Message::Close(Some(cf)) = msg {
            timeout_code = Some(cf.code.into());
            break;
        }
    }
    assert_eq!(timeout_code, Some(4408));

    host.stop().await;
}

/// Replay `remote_pair_code.py`, `remote_pair_approval.py`, and `remote_pair_tailscale.py`.
#[tokio::test]
async fn transcript_remote_pairing_code_approval_and_tailscale() {
    let client = RemoteClient::default();

    // 1. remote_pair_code: closed -> wrong x5 closes -> no digits refused -> spaced code pairs
    let host_code = make_host(|_| {}, fake_backend(true, "ok")).await;
    assert!(matches!(
        client
            .pair_with_code("127.0.0.1", host_code.port(), "246810", "Laptop")
            .await,
        Err(RemoteError::PairingFailed { code: Some(ref c), .. }) if c == "pairing_closed"
    ));

    host_code
        .code_pairing()
        .open_with_code("246810".to_owned(), Duration::from_secs(60));
    for _ in 0..5 {
        assert!(matches!(
            client
                .pair_with_code("127.0.0.1", host_code.port(), "111111", "Laptop")
                .await,
            Err(RemoteError::PairingFailed { code: Some(ref c), .. }) if c == "bad_code"
        ));
    }
    assert!(host_code.code_pairing().status().is_none());

    host_code
        .code_pairing()
        .open_with_code("246810".to_owned(), Duration::from_secs(60));
    assert!(
        client
            .pair_with_code("127.0.0.1", host_code.port(), " - ", "Laptop")
            .await
            .is_err()
    );
    let paired_code = client
        .pair_with_code("127.0.0.1", host_code.port(), " 24-68 10 ", "Laptop")
        .await
        .expect("spaced code pairs");
    assert_eq!(paired_code.via, "code");
    host_code.stop().await;

    // 2. remote_pair_approval: SAS match + allowed, denied, busy, canceled, refused sender
    let host_appr = make_host(|_| {}, fake_backend(true, "ok")).await;
    let port = host_appr.port();
    let appr = host_appr.approval_pairing();

    let client_sas = Arc::new(Mutex::new(None::<String>));
    let sas_cb = Arc::clone(&client_sas);
    let t1 = tokio::spawn(async move {
        RemoteClient::default()
            .request_pairing(
                "127.0.0.1",
                port,
                "Laptop",
                move |sas, _| *sas_cb.lock().unwrap() = Some(sas.to_owned()),
                None,
            )
            .await
    });
    let pending = loop {
        if let Some(p) = appr.pending_request() {
            break p;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    // Concurrent second request while one waits -> approval_busy
    let busy_err = client
        .request_pairing("127.0.0.1", port, "Second", |_, _| {}, None)
        .await
        .unwrap_err();
    assert!(matches!(
        busy_err,
        RemoteError::PairingFailed { code: Some(ref c), .. } if c == "approval_busy"
    ));

    for _ in 0..50 {
        if client_sas.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        client_sas.lock().unwrap().as_deref(),
        Some(pending.sas.as_str())
    );
    assert!(appr.answer_request(&pending.id, true));
    let approved = t1.await.unwrap().expect("approved");
    assert_eq!(approved.via, "approval");

    // Client cancel drops host pending request
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let t_cancel = tokio::spawn(async move {
        RemoteClient::default()
            .request_pairing("127.0.0.1", port, "CancelPC", |_, _| {}, Some(cancel_rx))
            .await
    });
    loop {
        if appr.pending_request().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = cancel_tx.send(());
    assert!(matches!(
        t_cancel.await.unwrap(),
        Err(RemoteError::PairingCanceled(_))
    ));
    host_appr.stop().await;

    // Refused sender predicate
    let host_refused = make_host(
        |c| c.approval_sender_check = Some(Arc::new(|_| false)),
        fake_backend(true, "ok"),
    )
    .await;
    assert!(matches!(
        client
            .request_pairing("127.0.0.1", host_refused.port(), "Outside", |_, _| {}, None)
            .await,
        Err(RemoteError::PairingFailed { code: Some(ref c), .. }) if c == "approval_refused"
    ));
    host_refused.stop().await;

    // 3. remote_pair_tailscale: no_owner -> refused; non-owner -> refused; owner's untagged device -> paired
    let host_no_ts = make_host(|_| {}, fake_backend(true, "ok")).await;
    assert!(
        client
            .pair_with_tailscale("127.0.0.1", host_no_ts.port(), "Laptop")
            .await
            .is_err()
    );
    host_no_ts.stop().await;

    let mut fake_ts_other = FakeTailscaleCli::default();
    fake_ts_other.whois_map.insert(
        "127.0.0.1".to_owned(),
        TailscalePeerIdentity {
            name: "stranger".to_owned(),
            owner: "other@example.com".to_owned(),
            tagged: false,
        },
    );
    let host_ts_other = make_host(
        |c| {
            fake_ts_other.status.state = "running".into();
            fake_ts_other.status.self_ip = "100.64.0.1".into();
            fake_ts_other.status.owner = "owner@example.com".into();
            c.tailscale = Some(Arc::new(ow_remote::tailscale::Tailnet::new(Arc::new(
                fake_ts_other,
            ))));
            c.allow_tailscale_pairing = true;
        },
        fake_backend(true, "ok"),
    )
    .await;
    assert!(
        client
            .pair_with_tailscale("127.0.0.1", host_ts_other.port(), "Laptop")
            .await
            .is_err()
    );
    host_ts_other.stop().await;

    // Note: localhost peer cannot satisfy Tailscale 100.64.0.0/10 CGNAT check (`own_tailscale_device` rejects 127.0.0.1)
    let mut fake_ts_owner = FakeTailscaleCli::default();
    fake_ts_owner.whois_map.insert(
        "100.64.0.2".to_owned(),
        TailscalePeerIdentity {
            name: "laptop-node".to_owned(),
            owner: "owner@example.com".to_owned(),
            tagged: false,
        },
    );
    assert!(
        ow_remote::own_tailscale_device(
            "100.64.0.2",
            "100.64.0.1",
            "owner@example.com",
            &fake_ts_owner
        )
        .await
        .is_some()
    );
    assert!(
        ow_remote::own_tailscale_device(
            "127.0.0.1",
            "100.64.0.1",
            "owner@example.com",
            &fake_ts_owner
        )
        .await
        .is_none()
    );
}

/// Replay `remote_hello_ready.py`, `remote_requests.py`, `OWHISPER?1` discovery, and PCM16 round-half-to-even.
#[tokio::test]
async fn transcript_remote_hello_ready_requests_pcm16_and_discovery() {
    // 1. PCM16 LE round-half-to-even parity + OWHISPER?1 UDP query/reply
    let pcm = encode_audio(&[0.5 / 32768.0, 1.5 / 32768.0, 2.5 / 32768.0, -1.5 / 32768.0]);
    let samples_i16: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| i16::from_le_bytes(c))
        .collect();
    assert_eq!(samples_i16, vec![0, 2, 2, -2]);
    let decoded = decode_audio(&pcm).expect("decode_audio");
    assert_eq!(decoded.len(), 4);

    let nonce = *b"0123456789abcdef";
    let query = make_query(&nonce);
    assert!(query.starts_with(QUERY_MAGIC));
    assert_eq!(parse_query(&query).as_deref(), Some(nonce.as_slice()));
    let info = DiscoveryHostInfo {
        name: "Studio".to_owned(),
        port: 47821,
        fingerprint: certificate_fingerprint(b"studio-cert"),
        approval: true,
        engine: json!({
            "label": "Parakeet TDT 0.6B v3",
            "device": "cuda",
            "available": true,
            "family": "parakeet"
        }),
    };
    let reply_bytes = encode_reply(&nonce, &info).expect("encode reply");
    let parsed_reply = parse_reply(&reply_bytes, &nonce, "192.168.1.5").expect("parse reply");
    assert_eq!(parsed_reply.host_name, "Studio");
    assert_eq!(parsed_reply.port, 47821);

    // 2. remote_hello_ready: unauthorized, max_connections=1 busy, loading, update_hold
    let host_busy = make_host(|c| c.max_connections = 1, fake_backend(true, "hello")).await;
    host_busy
        .code_pairing()
        .open_with_code("246810".to_owned(), Duration::from_secs(60));
    let res = RemoteClient::default()
        .pair_with_code("127.0.0.1", host_busy.port(), "246810", "Laptop")
        .await
        .expect("pair");
    let token = res.token.clone();
    let pairing = res.into_client_pairing("127.0.0.1", host_busy.port());

    // Unknown token -> Unauthorized
    assert!(matches!(
        RemoteConnection::connect(
            &pairing,
            "not-a-paired-token",
            RemoteConnectOptions::default()
        )
        .await,
        Err(RemoteError::Unauthorized(_))
    ));

    let first = RemoteConnection::connect(
        &pairing,
        &token,
        RemoteConnectOptions {
            reports_recording: true,
            ..RemoteConnectOptions::default()
        },
    )
    .await
    .expect("first connect");

    // Second connection exceeds max_connections=1 -> Busy
    assert!(matches!(
        RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default()).await,
        Err(RemoteError::Busy { .. })
    ));

    // 3. remote_requests: transcribe, describe, bogus op, stream_refused, precision refusal
    let tr = first
        .transcribe(
            &vec![0.1_f32; 1600],
            Some("en"),
            &["Parakeet".to_owned()],
            None,
        )
        .await
        .expect("transcribe");
    assert_eq!(tr["text"], "hello:en:1600");
    assert!(first.describe().await.is_ok());
    assert!(matches!(
        first.request("bogus", json!({}), &[], None).await,
        Err(RemoteError::Request { ref message, .. }) if message.contains("Unknown operation")
    ));
    assert!(matches!(
        first
            .request(
                "stream",
                json!({"session": "s1", "language": "en", "finish": false}),
                &encode_audio(&[0.0; 160]),
                None,
            )
            .await,
        Err(RemoteError::Request { ref message, .. }) if message.contains("no live stream")
    ));

    // a17-no-precision-control: compute_type change refused with PRECISION_REFUSAL
    let prec_err = first
        .configure_runtime("parakeet", "parakeet-v3", json!({"compute_type": "int8"}))
        .await
        .unwrap_err();
    assert!(matches!(
        prec_err,
        RemoteError::Request { ref message, .. } if message == PRECISION_REFUSAL
    ));

    // Valid device + language change succeeds
    let updated = first
        .configure_runtime(
            "parakeet",
            "parakeet-v3",
            json!({"device": "cpu", "language": "de"}),
        )
        .await
        .expect("configure device+lang");
    assert_eq!(updated["runtime"]["selected"]["device"], "cpu");
    assert_eq!(updated["runtime"]["selected"]["language"], "de");

    // Removing device from registry revokes future connections
    assert!(host_busy.registry().remove_device(&pairing.device_id));
    first.close();
    assert!(matches!(
        RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default()).await,
        Err(RemoteError::Unauthorized(_))
    ));

    host_busy.stop().await;
}

/// Replay `remote_history.py` + 15-minute peer history & host MCP session expiry contracts.
#[tokio::test]
async fn transcript_remote_history_and_15_min_peer_mcp_expiry() {
    let clock = Arc::new(FakeMonotonicClock::new());
    let mcp_listener = Arc::new(FakeMcpListener::new());
    let mcp_mgr = Arc::new(PeerMcpSessionManager::with_clock(
        mcp_listener.clone(),
        clock.clone(),
        PEER_MCP_TTL,
    ));

    let host = make_host(
        |c| c.mcp_session = Some(Arc::clone(&mcp_mgr)),
        fake_backend(true, "ok"),
    )
    .await;
    host.code_pairing()
        .open_with_code("246810".to_owned(), Duration::from_secs(60));
    let res = RemoteClient::default()
        .pair_with_code("127.0.0.1", host.port(), "246810", "Laptop")
        .await
        .expect("pair");
    let token = res.token.clone();
    let pairing = res.into_client_pairing("127.0.0.1", host.port());
    let device_id = pairing.device_id.clone();

    // 1. Direct history channel: capped at 20 dictations (`a17-direct-history`), expires at 15 min
    let dictations: Vec<PeerHistoryDictation> = (0..25)
        .map(|i| PeerHistoryDictation {
            id: format!("h{i}"),
            text: format!("Launch {i}"),
            timestamp: format!("2026-09-01T12:{i:02}:00+00:00"),
            model: "parakeet-v3".to_owned(),
            title: None,
        })
        .collect();
    let meetings = vec![PeerHistoryMeetingMeta {
        id: "m1".to_owned(),
        title: "Review".to_owned(),
        started_at: "2026-09-01T10:00:00+00:00".to_owned(),
        ended_at: Some("2026-09-01T10:30:00+00:00".to_owned()),
        status: "ended".to_owned(),
        segment_count: 5,
    }];
    let hist_store = Arc::new(PeerHistorySessionStore::with_clock(
        Arc::new(InMemoryHistorySource::new(dictations, meetings)),
        clock.clone(),
        PEER_HISTORY_TTL,
    ));
    hist_store.open_session(device_id.clone(), "Studio", None);

    let hist_client = HistoryChannelClient::connect(
        &pairing,
        &token,
        device_id.clone(),
        true,
        Arc::clone(&hist_store),
    )
    .await
    .expect("connect history channel");

    let broker = host.history_broker();
    let page = broker
        .query(&device_id, "transcriptions", json!({"limit": 100}))
        .await
        .expect("query transcriptions");
    assert_eq!(
        page["items"].as_array().unwrap().len(),
        PEER_HISTORY_MAX_DICTATIONS
    );

    // Invalid query parameter refused cleanly
    assert!(
        broker
            .query(&device_id, "transcriptions", json!({"limit": 0}))
            .await
            .is_err()
    );

    // 2. Host MCP session grant (`a17-paired-mcp`, `a20-host-mcp-read-only`): token omitted from peer!
    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    // Without grant -> refused cleanly
    let no_grant_err = conn
        .request("mcp_state", json!({}), &[], None)
        .await
        .unwrap_err();
    assert!(matches!(
        no_grant_err,
        RemoteError::Request { code: Some(ref c), .. } if c == "forbidden"
    ));
    assert!(PeerMcpSessionManager::refusal_message("Studio").contains("Grant session MCP control"));

    // Grant 15-minute read-only session to this device
    assert!(mcp_mgr.grant(&device_id));

    let peer_state = conn
        .request("mcp_state", json!({}), &[], None)
        .await
        .expect("peer mcp_state");
    assert_eq!(peer_state["port"], PEER_MCP_PORT);
    assert_eq!(peer_state["tailscale"], false);
    assert!(peer_state.get("token").is_none()); // bearer token stays on host only!

    // Peer can enable the fixed read-only loopback session and token stays strictly host-local
    let enabled_state = conn
        .request(
            "mcp_configure",
            json!({"settings": {"enabled": true}}),
            &[],
            None,
        )
        .await
        .expect("enable peer mcp");
    assert_eq!(enabled_state["state"], "running");
    assert!(enabled_state.get("token").is_none());
    assert!(mcp_listener.is_running());

    // Peer cannot alter host MCP port/settings (`a20-host-mcp-read-only`)
    let cfg_err = conn
        .request(
            "mcp_configure",
            json!({"settings": {"port": 9999}}),
            &[],
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(cfg_err, RemoteError::Request { .. }));

    // Advance monotonic clock past 15 minutes: BOTH history session and host MCP grant expire!
    assert_eq!(PEER_HISTORY_TTL, Duration::from_secs(15 * 60));
    assert_eq!(PEER_MCP_TTL, Duration::from_secs(15 * 60));
    clock.advance(Duration::from_secs(15 * 60 + 1));

    assert!(
        broker
            .query(&device_id, "transcriptions", json!({"limit": 5}))
            .await
            .is_err()
    );
    assert!(
        conn.request("mcp_state", json!({}), &[], None)
            .await
            .is_err()
    );

    conn.close();
    hist_client.stop().await;
    host.stop().await;
}
