//! Loopback (`127.0.0.1` ephemeral port) TLS WebSocket integration tests for `ow-remote`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use ow_engine::backend::{
    FakeSpeechBackend, ModelLoadConfig, ProgressUpdate, ReadyState, SpeechBackend,
    TranscribeOptions,
};
use ow_engine::{Transcript, TranscriptSegment};
use ow_remote::client::{
    HistoryChannelClient, RemoteClient, RemoteConnectOptions, RemoteConnection,
};
use ow_remote::discovery::{DiscoveryHostInfo, DiscoveryResponder, discover_hosts};
use ow_remote::history::{
    FakeMonotonicClock, InMemoryHistorySource, PEER_HISTORY_TTL, PeerHistoryDictation,
    PeerHistoryMeetingMeta, PeerHistorySessionStore,
};
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::mcp_session::{FakeMcpListener, PEER_MCP_PORT, PEER_MCP_TTL, PeerMcpSessionManager};
use ow_remote::pairing::ClientPairing;
use ow_remote::records::{HostRecordStore, ManualRecordSync};
use ow_remote::tls::{CertPinMode, HostIdentity, connect_tls_ws};
use ow_remote::wire::{
    ENGINE_PATH, NOT_FOUND_BODY, NOT_FOUND_TEXT, PRECISION_REFUSAL, dumps_default,
};
use ow_remote::{RemoteError, RemoteSpeechBackend};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

fn loaded_fake_backend(reply_text: &str) -> Arc<FakeSpeechBackend> {
    let backend = Arc::new(FakeSpeechBackend::new());
    backend
        .load_model(ModelLoadConfig {
            model_key: "parakeet-v3".into(),
            model_label: "Parakeet TDT 0.6B v3".into(),
            ..ModelLoadConfig::default()
        })
        .expect("load fake model");
    let text = reply_text.to_owned();
    backend.set_responder(move |samples: &[f32], opts: &TranscribeOptions| {
        let lang = opts.language.as_deref().unwrap_or("auto");
        let full = format!("{text} ({lang}, {} samples)", samples.len());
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

async fn start_test_host(
    name: &str,
    backend: Arc<dyn SpeechBackend>,
    record_store: Option<Arc<HostRecordStore>>,
    mcp_session: Option<Arc<PeerMcpSessionManager>>,
) -> RemoteHostServer {
    let identity = HostIdentity::generate("OpenWhisper", name).expect("generate identity");
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), name, identity);
    cfg.addresses = vec!["127.0.0.1".into()];
    cfg.record_store = record_store;
    cfg.mcp_session = mcp_session;
    RemoteHostServer::start(cfg, backend)
        .await
        .expect("start host")
}

async fn pair_client_with_code(host: &RemoteHostServer) -> (ClientPairing, String) {
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let client = RemoteClient::default();
    let res = client
        .pair_with_code("127.0.0.1", host.port(), "24-68 10", "Test Laptop")
        .await
        .expect("pair with code");
    let token = res.token.clone();
    let pairing = res.into_client_pairing("127.0.0.1", host.port());
    (pairing, token)
}

#[tokio::test]
async fn wrong_path_returns_exact_404_body() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let client = RemoteClient::default();
    let err = client
        .probe_path("127.0.0.1", host.port(), "/x")
        .await
        .unwrap_err();
    match err {
        RemoteError::HttpRejected { status, body, .. } => {
            assert_eq!(status, 404);
            assert_eq!(body, NOT_FOUND_BODY);
            assert_eq!(body.trim(), NOT_FOUND_TEXT);
        }
        other => panic!("expected HttpRejected 404, got: {other:?}"),
    }
    host.stop().await;
}

#[tokio::test]
async fn pinned_cert_verification_succeeds_and_rejects_wrong_cert() {
    let host_a = start_test_host("HostA", loaded_fake_backend("from A"), None, None).await;
    let host_b = start_test_host("HostB", loaded_fake_backend("from B"), None, None).await;
    assert_ne!(host_a.fingerprint(), host_b.fingerprint());

    let (pairing_a, token_a) = pair_client_with_code(&host_a).await;

    // Connecting to Host A with its pinned fingerprint succeeds.
    let conn_ok = RemoteConnection::connect(&pairing_a, &token_a, RemoteConnectOptions::default())
        .await
        .expect("pinned connect to HostA");
    assert!(conn_ok.alive());
    conn_ok.close();

    // Pointing Host A's pairing (pinned to A's cert) at Host B's port MUST fail with
    // CertificateMismatch before sending hello/token.
    let mut mitm_pairing = pairing_a.clone();
    mitm_pairing.port = host_b.port();
    let err = RemoteConnection::connect(&mitm_pairing, &token_a, RemoteConnectOptions::default())
        .await
        .err()
        .expect("wrong cert must be rejected");
    assert!(
        matches!(err, RemoteError::CertificateMismatch(_)),
        "expected CertificateMismatch, got {err:?}"
    );

    host_a.stop().await;
    host_b.stop().await;
}

/// Dropping a socket with unread bytes resets it. Windows then throws away the
/// close frame the other side had not read yet, and with it the reason.
#[tokio::test]
async fn hanging_up_on_a_client_that_is_still_sending_does_not_reset_the_link() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let mut raw = connect_tls_ws(
        "127.0.0.1",
        host.port(),
        ENGINE_PATH,
        CertPinMode::Pinned(host.fingerprint().to_owned()),
        Duration::from_secs(5),
        "OpenWhisper",
    )
    .await
    .unwrap();
    // The host refuses the first message, with the rest still on its way.
    raw.stream
        .feed(Message::Binary(vec![0].into()))
        .await
        .unwrap();
    raw.stream
        .feed(Message::text("x".repeat(256 * 1024)))
        .await
        .unwrap();
    raw.stream.flush().await.unwrap();

    let Message::Close(Some(close)) = raw.stream.next().await.unwrap().unwrap() else {
        panic!("expected the host to close the link");
    };
    assert_eq!(u16::from(close.code), 4400);
    use tokio_tungstenite::tungstenite::Error;
    while let Some(next) = raw.stream.next().await {
        match next {
            Ok(_) => {}
            // A plain hang-up. The goodbye is complete by now.
            Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => panic!("the host reset the link: {err}"),
        }
    }
    host.stop().await;
}

#[tokio::test]
async fn ready_is_withheld_if_the_engine_changes_during_the_handshake() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    let backend = loaded_fake_backend("ok");
    let engine = backend.clone();
    let switch = Arc::new(AtomicBool::new(false));
    let switch_next = switch.clone();
    // Listing addresses happens after the engine and runtime snapshot, before sending ready.
    cfg.address_source = Some(Arc::new(move || {
        if switch_next.swap(false, Ordering::AcqRel) {
            engine
                .load_model(ModelLoadConfig {
                    model_key: "parakeet-v2".into(),
                    model_label: "Parakeet v2".into(),
                    ..Default::default()
                })
                .unwrap();
        }
        vec!["127.0.0.1".into()]
    }));
    let host = RemoteHostServer::start(cfg, backend).await.unwrap();
    let (pair, token) = pair_client_with_code(&host).await;
    switch.store(true, Ordering::Release);
    let mut raw = connect_tls_ws(
        "127.0.0.1",
        host.port(),
        ENGINE_PATH,
        CertPinMode::Pinned(host.fingerprint().to_owned()),
        Duration::from_secs(5),
        "OpenWhisper",
    )
    .await
    .unwrap();
    let hello = json!({"type": "hello", "protocol": 1, "token": token});
    raw.stream
        .send(Message::text(hello.to_string()))
        .await
        .unwrap();
    let Message::Close(Some(close)) = raw.stream.next().await.unwrap().unwrap() else {
        panic!("the host sent a stale ready instead of closing");
    };
    assert_eq!(u16::from(close.code), 4409);
    assert!(host.connected_device_ids().is_empty());

    let conn = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    assert_eq!(conn.ready()["engine"]["model"], "parakeet-v2");
    assert_eq!(conn.ready()["runtime"]["model"], "parakeet-v2");
    assert_eq!(conn.ready()["capabilities"]["host_stats"], false);
    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn ready_advertises_stats_and_only_accepts_a_plain_request_from_the_paired_device() {
    use ow_remote::stats::{HostStatsSink, HostWork};

    #[derive(Default)]
    struct Stats(Mutex<Vec<String>>);

    impl HostStatsSink for Stats {
        fn record(&self, _: HostWork) {}

        fn snapshot(&self, device_id: &str) -> Result<Value, String> {
            let mut reads = self.0.lock().unwrap();
            reads.push(device_id.to_owned());
            if reads.len() > 1 {
                return Err("local database diagnostic".into());
            }
            Ok(json!({"requests_all_time": 12}))
        }
    }

    let stats = Arc::new(Stats::default());
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.stats = Some(stats.clone());
    let host = RemoteHostServer::start(cfg, loaded_fake_backend("ok"))
        .await
        .unwrap();
    let (pair, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    // Python RemoteEngineService.remote_host_stats checks this flag before it asks.
    assert_eq!(conn.ready()["capabilities"]["host_stats"], true);
    for (fields, payload) in [
        (json!({"device_id": "another"}), &[][..]),
        (json!({}), &[1][..]),
    ] {
        let err = conn
            .request("host_stats", fields, payload, None)
            .await
            .unwrap_err();
        assert!(matches!(err, RemoteError::Request { code: Some(c), .. } if c == "bad_request"));
    }
    let summary = conn
        .request("host_stats", json!({}), &[], None)
        .await
        .unwrap();
    assert_eq!(summary["requests_all_time"], 12);
    assert_eq!(*stats.0.lock().unwrap(), [pair.device_id]);
    let err = conn
        .request("host_stats", json!({}), &[], None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RemoteError::Request { code: Some(c), message, .. }
        if c == "error" && message == "Could not load host stats.")
    );
    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn host_refreshes_its_lan_address_when_a_paired_device_returns() {
    use ow_remote::lan_address::{LanInterface, host_addresses_from};
    let vpn = LanInterface {
        name: "wg0".into(),
        address: "10.0.0.7".into(),
        ..Default::default()
    };
    let routes = vec![vpn.address.clone(), "100.64.0.3".into()];
    assert_eq!(
        host_addresses_from(std::slice::from_ref(&vpn), &routes),
        ["100.64.0.3"]
    );
    let lan = Arc::new(Mutex::new("192.0.2.1".to_owned()));
    let address = lan.clone();
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.address_source = Some(Arc::new(move || {
        let wifi = LanInterface {
            name: "Wi-Fi".into(),
            address: address.lock().unwrap().clone(),
            prefix: 24,
            ..Default::default()
        };
        host_addresses_from(&[vpn.clone(), wifi], &routes)
    }));
    let host = RemoteHostServer::start(cfg, loaded_fake_backend("ok"))
        .await
        .unwrap();
    let (pair, token) = pair_client_with_code(&host).await;
    assert_eq!(pair.alternates, ["192.0.2.1", "100.64.0.3"]);
    *lan.lock().unwrap() = "192.0.2.20".into();
    let conn = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    assert_eq!(
        conn.ready()["host"]["addresses"],
        json!(["192.0.2.20", "100.64.0.3"])
    );
    conn.close();
    host.stop().await;
}

async fn advertised_at(fp: &str, port: u16) -> DiscoveryResponder {
    let info = DiscoveryHostInfo {
        name: "Studio".into(),
        port,
        fingerprint: fp.to_owned(),
        approval: true,
        engine: json!({}),
    };
    DiscoveryResponder::start(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(move || info.clone()),
    )
    .await
    .unwrap()
}

fn routed_options(
    pairing: &ClientPairing,
    target: std::net::SocketAddr,
) -> (RemoteConnectOptions, Arc<std::sync::atomic::AtomicUsize>) {
    let mut settings = ow_core::AppSettings::default();
    settings.remote.remote_engine_client = Some(serde_json::from_value(json!(pairing)).unwrap());
    let searches = Arc::new(std::sync::atomic::AtomicUsize::default());
    let count = searches.clone();
    let routes = ow_remote::HostRoutes::new(
        Arc::new(std::sync::RwLock::new(settings)),
        |_| Ok(()),
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            vec![target]
        },
    );
    (
        RemoteConnectOptions {
            routes: Some(Arc::new(routes)),
            connect_timeout: Duration::from_secs(1),
            ..Default::default()
        },
        searches,
    )
}

#[tokio::test]
async fn reused_endpoint_can_recover_only_at_the_paired_certificate() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let other = start_test_host("Other", loaded_fake_backend("other"), None, None).await;
    let (mut pairing, token) = pair_client_with_code(&host).await;
    pairing.port = other.port();
    let responder = advertised_at(host.fingerprint(), host.port()).await;
    let (options, searches) = routed_options(&pairing, responder.local_addr());
    for _ in 0..2 {
        // A long-lived backend still holds the original pairing. Its next
        // attempt must use the port learned by the previous authenticated one.
        let conn = RemoteConnection::connect(&pairing, &token, options.clone())
            .await
            .unwrap();
        assert_eq!(conn.where_str(), format!("127.0.0.1:{}", host.port()));
        assert_eq!(conn.ready()["host"]["name"], "Studio");
        conn.close();
    }
    assert_eq!(searches.load(std::sync::atomic::Ordering::Relaxed), 1);
    pairing.port = host.port();
    let (fresh, denied_searches) = routed_options(&pairing, responder.local_addr());
    assert!(matches!(
        RemoteConnection::connect(&pairing, "revoked", fresh).await,
        Err(RemoteError::Unauthorized(_))
    ));
    assert_eq!(
        denied_searches.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    responder.stop().await;
    other.stop().await;
    host.stop().await;
}

#[tokio::test]
async fn forged_discovery_never_gets_a_hello_and_the_initial_error_survives() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let (mut pairing, token) = pair_client_with_code(&host).await;
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    pairing.port = closed.local_addr().unwrap().port();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let responder = advertised_at(host.fingerprint(), listener.local_addr().unwrap().port()).await;
    let (options, searches) = routed_options(&pairing, responder.local_addr());
    let stranger = HostIdentity::generate("OpenWhisper", "Stranger")
        .unwrap()
        .tls_acceptor()
        .unwrap();
    let checked = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        // TLS must fail before the application can exchange even the WebSocket upgrade.
        assert!(stranger.accept(socket).await.is_err());
    });
    let err = RemoteConnection::connect(&pairing, &token, options)
        .await
        .err()
        .unwrap();
    assert!(matches!(err, RemoteError::Unreachable { .. }));
    assert!(err.to_string().contains(&pairing.address()));
    tokio::time::timeout(Duration::from_secs(3), checked)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(searches.load(std::sync::atomic::Ordering::Relaxed), 1);
    responder.stop().await;
    host.stop().await;
}

#[tokio::test]
async fn probe_and_protocol_version_mismatch() {
    let host = start_test_host("Studio", loaded_fake_backend("hi"), None, None).await;
    let client = RemoteClient::default();

    let probe = client
        .probe_host("127.0.0.1", host.port())
        .await
        .expect("probe");
    assert_eq!(probe.protocol, 1);
    assert_eq!(probe.host_name, "Studio");
    assert!(probe.approval);
    assert_eq!(probe.fingerprint, host.fingerprint());
    assert_eq!(probe.engine["available"], true);

    // Raw client sending protocol: 2 gets exact protocol error + close 4400.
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
    let bad_hello = dumps_default(&json!({
        "type": "hello",
        "protocol": 2,
        "token": "not-a-token"
    }))
    .unwrap();
    raw.stream
        .send(Message::Text(bad_hello.into()))
        .await
        .unwrap();

    let reply_msg = raw.stream.next().await.unwrap().unwrap();
    let Message::Text(reply_txt) = reply_msg else {
        panic!("expected text error reply");
    };
    let reply_json: Value = serde_json::from_str(reply_txt.as_str()).unwrap();
    assert_eq!(reply_json["type"], "error");
    assert_eq!(reply_json["code"], "protocol");

    let close_msg = raw.stream.next().await.unwrap().unwrap();
    let Message::Close(Some(cf)) = close_msg else {
        panic!("expected close frame");
    };
    let close_code: u16 = cf.code.into();
    assert_eq!(close_code, 4400);

    host.stop().await;
}

#[tokio::test]
async fn code_pairing_wrong_attempts_and_success() {
    let host = start_test_host("Studio", loaded_fake_backend("hi"), None, None).await;
    let client = RemoteClient::default();

    // Closed pairing fails.
    let err = client
        .pair_with_code("127.0.0.1", host.port(), "246810", "Laptop")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RemoteError::PairingFailed {
            code: Some(ref c),
            ..
        } if c == "pairing_closed"
    ));

    // Open pairing, fail 5 times -> 5th attempt closes pairing.
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    for i in 1..=5 {
        let err = client
            .pair_with_code("127.0.0.1", host.port(), "111111", "Laptop")
            .await
            .unwrap_err();
        match err {
            RemoteError::PairingFailed { code, message } => {
                assert_eq!(code.as_deref(), Some("bad_code"));
                if i == 5 {
                    assert!(message.contains("Too many wrong codes"));
                }
            }
            other => panic!("unexpected error on attempt {i}: {other:?}"),
        }
    }
    assert!(host.code_pairing().status().is_none());

    // Reopen and pair with formatted digits.
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let paired = client
        .pair_with_code("127.0.0.1", host.port(), " 24-68 10 ", "Laptop")
        .await
        .expect("pair");
    assert_eq!(paired.fingerprint, host.fingerprint());
    assert_eq!(paired.via, "code");
    assert!(!paired.token.is_empty());

    host.stop().await;
}

#[tokio::test]
async fn sas_approval_pairing_allow_deny_and_cancel() {
    let host = start_test_host("Studio", loaded_fake_backend("hi"), None, None).await;
    let port = host.port();
    let approval = host.approval_pairing();

    // 1. Allowed: verify identical 6-digit SAS on both host and client.
    let client_sas = Arc::new(Mutex::new(None::<String>));
    let client_sas_cb = Arc::clone(&client_sas);
    let pair_task = tokio::spawn(async move {
        RemoteClient::default()
            .request_pairing(
                "127.0.0.1",
                port,
                "Laptop",
                move |sas, _fmt| {
                    *client_sas_cb.lock().unwrap() = Some(sas.to_owned());
                },
                None,
            )
            .await
    });

    // Wait for host to receive client nonce and compute SAS.
    let pending = loop {
        if let Some(p) = approval.pending_request() {
            break p;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    // Wait briefly for client callback too.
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
    assert!(approval.answer_request(&pending.id, true));

    let res = pair_task.await.unwrap().expect("approved pairing");
    assert_eq!(res.via, "approval");
    assert_eq!(res.fingerprint, host.fingerprint());

    // 2. Denied by owner.
    let deny_task = tokio::spawn(async move {
        RemoteClient::default()
            .request_pairing("127.0.0.1", port, "Guest", |_, _| {}, None)
            .await
    });
    let pending2 = loop {
        if let Some(p) = approval.pending_request() {
            break p;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(approval.answer_request(&pending2.id, false));
    let deny_err = deny_task.await.unwrap().unwrap_err();
    assert!(matches!(
        deny_err,
        RemoteError::PairingFailed {
            code: Some(ref c),
            ..
        } if c == "pair_denied"
    ));

    // 3. Canceled by client.
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let cancel_task = tokio::spawn(async move {
        RemoteClient::default()
            .request_pairing("127.0.0.1", port, "CanceledPC", |_, _| {}, Some(cancel_rx))
            .await
    });
    loop {
        if approval.pending_request().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = cancel_tx.send(());
    let cancel_err = cancel_task.await.unwrap().unwrap_err();
    assert!(matches!(cancel_err, RemoteError::PairingCanceled(_)));

    host.stop().await;
}

#[tokio::test]
async fn audio_transcription_over_tls_via_remote_speech_backend() {
    let fake_backend = loaded_fake_backend("Hello over TLS");
    let host = start_test_host("Studio", fake_backend, None, None).await;
    let (pairing, token) = pair_client_with_code(&host).await;

    // Exercise RemoteSpeechBackend implementing ow_engine::SpeechBackend (sync trait calls inside
    // spawn_blocking to verify it works cleanly alongside a live Tokio host).
    let transcript = tokio::task::spawn_blocking(move || {
        let remote = RemoteSpeechBackend::new(pairing, token);
        let info = remote
            .load_model(ModelLoadConfig::default())
            .expect("load remote backend");
        assert_eq!(info.state, ReadyState::Ready);
        assert!(info.device_info.contains("Studio"));
        assert_eq!(remote.host_models().len(), 1);

        let link = remote.link_status();
        assert_eq!(link.state, "connected");
        assert_eq!(link.route, "local network");
        assert_eq!(link.engine_label, "Parakeet TDT 0.6B v3");
        assert_eq!(link.device, info.active_device.unwrap().label());
        assert!(link.compute_type.is_empty() && link.gpu_name.is_empty());

        let progress_events = Arc::new(Mutex::new(Vec::<ProgressUpdate>::new()));
        let progress_clone = Arc::clone(&progress_events);
        let samples = vec![0.25_f32; 1600]; // 100 ms of audible PCM
        let opts = TranscribeOptions {
            language: Some("en".into()),
            phrases: vec![],
            cancel: ow_engine::CancellationToken::none(),
        };
        let transcript = remote
            .transcribe(
                &samples,
                &opts,
                Some(Arc::new(move |u| {
                    progress_clone.lock().unwrap().push(u);
                })),
            )
            .expect("remote transcribe");

        assert!(progress_events.lock().unwrap().len() >= 2);

        remote.unload().expect("unload");
        assert_eq!(remote.runtime_info().state, ReadyState::Offline);
        let link = remote.link_status();
        assert!(link.engine_label.is_empty() && link.device.is_empty());
        transcript
    })
    .await
    .unwrap();

    assert_eq!(transcript.text, "Hello over TLS (en, 1600 samples)");
    let session = host.session();
    assert!(session.sharing_running);
    assert_eq!(session.engine_label, "Parakeet TDT 0.6B v3");
    assert_eq!(session.session_transcriptions, 1);
    assert_eq!(session.session_errors, 0);
    assert_eq!(transcript.segments.len(), 1);
    assert!((transcript.audio_processed_s - 0.1).abs() < 1e-6);

    host.stop().await;
}

#[tokio::test]
async fn precision_change_refused_and_device_language_applied() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    // Precision (`compute_type`) change MUST be refused with exact message (`a17-no-precision-control`).
    let err = conn
        .configure_runtime("parakeet", "parakeet-v3", json!({"compute_type": "int8"}))
        .await
        .unwrap_err();
    match err {
        RemoteError::Request { message, .. } => {
            assert_eq!(message, PRECISION_REFUSAL);
        }
        other => panic!("expected Request precision refusal, got {other:?}"),
    }

    // Valid device and language changes succeed.
    let updated = conn
        .configure_runtime(
            "parakeet",
            "parakeet-v3",
            json!({"device": "cpu", "language": "es"}),
        )
        .await
        .expect("configure device+language");
    assert_eq!(updated["runtime"]["selected"]["device"], "cpu");
    assert_eq!(updated["runtime"]["selected"]["language"], "es");

    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn update_hold_recording_reservation_and_engine_changed() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(
        &pairing,
        &token,
        RemoteConnectOptions {
            reports_recording: true,
            ..RemoteConnectOptions::default()
        },
    )
    .await
    .expect("connect");

    let rec_id = "0123456789abcdef0123456789abcdef";

    // Recording reservation blocks prepare_update until ended.
    conn.recording_activity("recording_begin", rec_id)
        .await
        .expect("recording_begin");
    let blocked = host.prepare_update();
    assert!(blocked.get("reason").is_some());
    assert_eq!(host.update_status().active_recordings, 1);

    conn.recording_activity("recording_end", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .await
        .unwrap();
    assert_eq!(
        host.update_status().active_recordings,
        1,
        "a late end must not clear a different take"
    );

    conn.recording_activity("recording_end", rec_id)
        .await
        .expect("recording_end");
    let hold = host.prepare_update();
    let hold_token = hold["token"].as_str().expect("hold token").to_owned();
    assert!(host.update_status().active);

    // During update hold, transcribe and recording_begin return `engine_reloading`.
    let tr_err = conn
        .transcribe(&[0.1; 160], Some("en"), &[], None)
        .await
        .unwrap_err();
    assert!(matches!(
        tr_err,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "engine_reloading"
    ));

    let rb_err = conn
        .recording_activity("recording_begin", rec_id)
        .await
        .unwrap_err();
    assert!(matches!(
        rb_err,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "engine_reloading"
    ));

    // Describe still works during update hold.
    assert!(conn.describe().await.is_ok());

    assert!(host.cancel_update(&hold_token));
    assert!(!host.update_status().active);

    // Engine identity change closes connection with engine_changed (4409).
    host.bump_engine_identity();
    let chg_err = conn.describe().await.unwrap_err();
    assert!(matches!(
        chg_err,
        RemoteError::ConnectionLost { sent: true, .. }
    ));
    assert!(conn.closed_for_engine_change());

    host.stop().await;
}

#[tokio::test]
async fn manual_record_transfer_over_tls_and_backup_gate() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(HostRecordStore::in_memory(tmp.path().to_path_buf()));
    let host = start_test_host(
        "Studio",
        loaded_fake_backend("ok"),
        Some(store.clone()),
        None,
    )
    .await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    let sync = ManualRecordSync::new();
    assert!(sync.manual_transfers());

    let dict_payload = sync
        .prepare_manual_upload(
            "dictation",
            "dict-1",
            json!({"text": "Saved over TLS", "timestamp": "2026-12-14T12:00:00+00:00"}),
            BTreeMap::new(),
            false,
        )
        .expect("prepare dictation");

    // Host has keep_records = false by default -> forbidden.
    let err = sync
        .upload_over_connection(&conn, &dict_payload)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "forbidden"
    ));

    // Enable record storage -> upload dictation + meeting (without audio).
    host.set_keep_records(true);
    let committed = sync
        .upload_over_connection(&conn, &dict_payload)
        .await
        .expect("upload dictation");
    assert_eq!(committed["stored"], true);

    let mut meeting_files = BTreeMap::new();
    meeting_files.insert("notes.md".into(), b"# Standup Notes".to_vec());
    meeting_files.insert("recording.wav".into(), b"RIFFDATA".to_vec());
    let meeting_payload = sync
        .prepare_manual_upload(
            "meeting",
            "meet-1",
            json!({"title": "Standup", "started_at": "2026-12-14T11:00:00+00:00"}),
            meeting_files,
            false, // audio excluded!
        )
        .expect("prepare meeting");
    assert!(!meeting_payload.attachments.contains_key("recording.wav"));
    sync.upload_over_connection(&conn, &meeting_payload)
        .await
        .expect("upload meeting");

    // Bring back returns dictations ONLY (`a17-retention`).
    let brought = sync.bring_back_dictations(&conn).await.expect("bring back");
    assert_eq!(brought.len(), 1);
    assert_eq!(brought[0].record_id, "dict-1");
    assert_eq!(brought[0].manifest["text"], "Saved over TLS");

    // Skip existing history before opening individual records. A failed
    // insert must not leave any recording on disk, even across chunk boundaries.
    let mut audio = b"RIFF0000WAVE".to_vec();
    audio.resize(1024 * 1024 + 13, 42);
    let spoken = sync
        .prepare_manual_upload(
            "dictation",
            "spoken",
            json!({"text":"Speech","audio":"audio/sample.wav"}),
            BTreeMap::from([("audio/sample.wav".to_owned(), audio.clone())]),
            true,
        )
        .unwrap();
    sync.upload_over_connection(&conn, &spoken).await.unwrap();
    let root = tmp.path().join("restored");
    let mut saved = Vec::new();
    for fail in [true, false] {
        let outcome = sync
            .restore_missing_dictations(
                &conn,
                &root,
                |id| Ok(id == "dict-1"),
                |id, manifest, path| {
                    assert_eq!(id, "spoken");
                    assert_eq!(manifest["text"], "Speech");
                    let path = path.unwrap();
                    assert_eq!(path.parent().unwrap(), root);
                    assert_eq!(std::fs::read(path).unwrap(), audio);
                    if fail {
                        return Err(RemoteError::HistoryUnavailable("test insert failed".into()));
                    }
                    saved.push(path.to_owned());
                    Ok(())
                },
            )
            .await;
        assert_eq!(outcome.is_err(), fail, "{outcome:?}");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), saved.len());
    }
    assert_eq!(saved.len(), 1);
    assert_eq!(std::fs::read(&saved[0]).unwrap(), audio);
    sync.restore_missing_dictations(
        &conn,
        &root,
        |_| Ok(true),
        |_, _, _| panic!("should skip existing IDs"),
    )
    .await
    .unwrap();

    // Backup lock gate pauses host record operations with `code: "busy"`.
    {
        let gate = store.gate();
        let _backup_guard = gate.pause(Duration::from_millis(200)).expect("pause gate");
        let busy_err = conn
            .request("records_list", json!({"kind": "dictation"}), &[], None)
            .await
            .unwrap_err();
        assert!(matches!(
            busy_err,
            RemoteError::Request {
                code: Some(ref c),
                retry_after_ms: Some(1000),
                ..
            } if c == "busy"
        ));
    }

    // After backup releases gate, listing succeeds again.
    let listed = conn
        .request("records_list", json!({"kind": "dictation"}), &[], None)
        .await
        .expect("list after backup");
    assert_eq!(listed["records"].as_array().unwrap().len(), 2);

    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn peer_history_15_min_session_over_tls_direct_history_channel() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let device_id = pairing.device_id.clone();

    let dictations: Vec<PeerHistoryDictation> = (0..25)
        .map(|i| PeerHistoryDictation {
            id: format!("h{i}"),
            text: format!("Note {i}"),
            timestamp: format!("2026-12-14T12:{i:02}:00+00:00"),
            model: "parakeet-v3".into(),
            title: None,
        })
        .collect();
    let meetings = vec![PeerHistoryMeetingMeta {
        id: "m1".into(),
        title: "Architecture Sync".into(),
        started_at: "2026-12-14T10:00:00+00:00".into(),
        ended_at: Some("2026-12-14T10:30:00+00:00".into()),
        status: "ended".into(),
        segment_count: 42,
    }];
    let source = Arc::new(InMemoryHistorySource::new(dictations, meetings));
    let clock = Arc::new(FakeMonotonicClock::new());
    let store = Arc::new(PeerHistorySessionStore::with_clock(
        source,
        clock.clone(),
        PEER_HISTORY_TTL,
    ));
    store.open_session(device_id.clone(), "Studio", None);

    let history_client = HistoryChannelClient::connect(
        &pairing,
        &token,
        device_id.clone(),
        true,
        Arc::clone(&store),
    )
    .await
    .expect("connect history channel");

    // Host queries paired client's history over TLS.
    let broker = host.history_broker();
    let res = broker
        .query(&device_id, "transcriptions", json!({"limit": 100}))
        .await
        .expect("query transcriptions");
    assert_eq!(res["items"].as_array().unwrap().len(), 20);

    let m = broker
        .query(&device_id, "meetings", json!({}))
        .await
        .expect("query meetings");
    assert_eq!(m["meetings"][0]["title"], "Architecture Sync");

    // Advance fake clock past 15 minutes -> session expires cleanly!
    clock.advance(Duration::from_secs(15 * 60 + 1));
    let expired = broker
        .query(&device_id, "transcriptions", json!({"limit": 5}))
        .await
        .unwrap_err();
    assert!(matches!(
        expired,
        RemoteError::HistoryUnavailable(ref c) if c == "sharing_disabled"
    ));

    history_client.stop().await;
    host.stop().await;
}

#[tokio::test]
async fn host_mcp_15_min_read_only_grant_over_tls_never_leaks_token() {
    let listener = Arc::new(FakeMcpListener::new());
    let clock = Arc::new(FakeMonotonicClock::new());
    let mcp_mgr = Arc::new(PeerMcpSessionManager::with_clock(
        listener.clone(),
        clock.clone(),
        PEER_MCP_TTL,
    ));

    let host = start_test_host(
        "Studio",
        loaded_fake_backend("ok"),
        None,
        Some(mcp_mgr.clone()),
    )
    .await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let device_id = pairing.device_id.clone();

    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    // Before grant -> refused with exact `a17-paired-mcp` wording.
    let refused = conn.mcp_request("mcp_state", None).await.unwrap_err();
    match refused {
        RemoteError::Request { code, message, .. } => {
            assert_eq!(code.as_deref(), Some("forbidden"));
            assert_eq!(message, PeerMcpSessionManager::refusal_message("Studio"));
        }
        other => panic!("expected forbidden MCP refusal, got {other:?}"),
    }

    // Grant 15-minute read-only session to this paired device.
    assert!(mcp_mgr.grant(&device_id));

    // Trying to alter host MCP port or settings other than `enabled` is rejected.
    let bad = conn
        .mcp_request(
            "mcp_configure",
            Some(json!({"enabled": true, "port": 9000})),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        bad,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "bad_request"
    ));

    // Enabling starts fixed loopback listener on 8768; token stays host-only!
    let enabled = conn
        .mcp_request("mcp_configure", Some(json!({"enabled": true})))
        .await
        .expect("enable mcp session");
    assert_eq!(enabled["state"], "running");
    assert_eq!(enabled["port"], PEER_MCP_PORT);
    assert_eq!(enabled["tailscale"], false);

    let host_token = mcp_mgr.local_token().expect("host-only bearer token");
    assert!(!host_token.is_empty());
    assert!(!enabled.to_string().contains(&host_token));

    // Advancing clock past 15 minutes revokes grant and stops listener.
    clock.advance(Duration::from_secs(15 * 60 + 1));
    let after_expiry = conn.mcp_request("mcp_state", None).await.unwrap_err();
    assert!(matches!(
        after_expiry,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "forbidden"
    ));
    assert!(!listener.is_running());
    assert!(mcp_mgr.local_token().is_none());

    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn udp_discovery_finds_live_host_on_loopback() {
    let backend = loaded_fake_backend("ok");
    let host = start_test_host("DiscoveryStudio", backend.clone(), None, None).await;
    let engine = host.discovery_engine_source();
    assert_eq!(engine()["label"], "Parakeet TDT 0.6B v3");
    let info = DiscoveryHostInfo {
        name: "DiscoveryStudio".into(),
        port: host.port(),
        fingerprint: host.fingerprint().to_owned(),
        approval: true,
        engine: Value::Null,
    };
    let responder = DiscoveryResponder::start(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(move || DiscoveryHostInfo {
            engine: engine(),
            ..info.clone()
        }),
    )
    .await
    .expect("start discovery");

    host.set_engine_settled(false);
    assert_eq!(host.discovery_engine_source()()["available"], false);
    backend
        .load_model(ModelLoadConfig {
            model_key: "parakeet-v3".into(),
            model_label: "Replacement engine".into(),
            requested_device: ow_engine::DevicePreference::Cpu,
            ..Default::default()
        })
        .unwrap();
    host.set_engine_settled(true);

    let hosts = discover_hosts(
        &[responder.local_addr()],
        Duration::from_millis(500),
        Some(host.fingerprint()),
    )
    .await
    .expect("discover");
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].port, host.port());
    assert_eq!(hosts[0].fingerprint, host.fingerprint());

    // Probe the discovered host over TLS!
    let probe = RemoteClient::default()
        .probe_host(&hosts[0].address, hosts[0].port)
        .await
        .expect("probe discovered host");
    assert_eq!(probe.fingerprint, hosts[0].fingerprint);
    assert_eq!(hosts[0].engine, probe.engine);
    assert_eq!(
        probe.engine,
        json!({
            "label":"Replacement engine","device":"cpu","available":true,"family":"parakeet"
        })
    );

    responder.stop().await;
    host.stop().await;
}

#[tokio::test]
async fn host_runtime_controller_callbacks_and_precision_refusal() {
    use ow_remote::host::RemoteHostRuntimeController;

    #[derive(Default)]
    struct RecordingController {
        calls: Mutex<Vec<String>>,
        reject_model: Mutex<Option<String>>,
    }

    impl RemoteHostRuntimeController for RecordingController {
        fn configure_runtime(
            &self,
            family: &str,
            model: &str,
            changes: &ow_remote::controls::Changes,
        ) -> Result<Value, RemoteError> {
            let device = changes.device.as_deref();
            let language = changes.language.as_deref();
            self.calls.lock().unwrap().push(format!(
                "configure_runtime:{family}:{model}:{device:?}:{language:?}"
            ));
            Ok(json!({}))
        }

        fn select_model(
            &self,
            family: &str,
            model: &str,
            device: Option<&str>,
        ) -> Result<Value, RemoteError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("select_model:{family}:{model}:{device:?}"));
            if self.reject_model.lock().unwrap().as_deref() == Some(model) {
                return Err(RemoteError::Request {
                    code: Some("not_found".to_owned()),
                    message: "Model is not installed on host.".to_owned(),
                    retry_after_ms: None,
                });
            }
            Ok(json!({}))
        }

        fn list_models_catalog(&self) -> Result<Value, RemoteError> {
            self.calls.lock().unwrap().push("model_catalog".to_owned());
            Ok(json!({
                "families": [{
                    "family": "parakeet",
                    "models": [
                        { "model": "parakeet-v3", "label": "Parakeet TDT 0.6B v3", "downloaded": true },
                        { "model": "parakeet-v2", "label": "Parakeet TDT 0.6B v2", "downloaded": false }
                    ]
                }]
            }))
        }

        fn download_model(&self, family: &str, model: &str) -> Result<Value, RemoteError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("download_model:{family}:{model}"));
            Ok(
                json!({ "job": "download_model", "family": family, "model": model, "started": true }),
            )
        }

        fn install_runtime(
            &self,
            family: &str,
            model: &str,
            device: &str,
        ) -> Result<Value, RemoteError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("install_runtime:{family}:{model}:{device}"));
            Ok(
                json!({ "job": "install_runtime", "family": family, "model": model, "device": device, "started": true }),
            )
        }
    }

    let controller = Arc::new(RecordingController::default());
    *controller.reject_model.lock().unwrap() = Some("missing-model".to_owned());

    let identity = HostIdentity::generate("OpenWhisper", "ManagedHost").expect("generate identity");
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "ManagedHost", identity);
    cfg.addresses = vec!["127.0.0.1".into()];
    cfg.allow_model_management = false;
    cfg.runtime_controller = Some(controller.clone());

    let host = RemoteHostServer::start(cfg, loaded_fake_backend("ok"))
        .await
        .expect("start host");
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    // 1. Precision control (`compute_type`) is ALWAYS refused with exact copy and NEVER hits controller.
    let prec_err = conn
        .request(
            "configure_runtime",
            json!({
                "family": "parakeet",
                "model": "parakeet-v3",
                "settings": { "compute_type": "int8" }
            }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
    assert_eq!(prec_err.to_string(), PRECISION_REFUSAL);
    assert!(controller.calls.lock().unwrap().is_empty());

    // 2. Valid configure_runtime invokes controller callback and returns updated runtime.
    let cfg_ok = conn
        .request(
            "configure_runtime",
            json!({
                "family": "parakeet",
                "model": "parakeet-v3",
                "settings": { "device": "cpu", "language": "fr" }
            }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("configure_runtime");
    assert_eq!(cfg_ok["runtime"]["selected"]["language"], "fr");
    assert_eq!(cfg_ok["runtime"]["selected"]["device"], "cpu");

    // 3. Model management disabled -> forbidden BEFORE invoking controller.
    let forbidden_err = conn
        .request(
            "model_catalog",
            json!({}),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        forbidden_err,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "forbidden"
    ));

    // 4. Enable model management -> catalog, download_model, install_runtime, select_model invoke controller.
    host.set_model_management(true);
    let catalog = conn
        .request(
            "model_catalog",
            json!({}),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("model_catalog");
    assert_eq!(
        catalog["families"][0]["models"].as_array().unwrap().len(),
        2
    );

    let dl = conn
        .request(
            "download_model",
            json!({ "family": "parakeet", "model": "parakeet-v2" }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("download_model");
    assert_eq!(dl["started"], true);

    let inst = conn
        .request(
            "install_runtime",
            json!({
                "family": "parakeet",
                "model": "parakeet-v3",
                "device": "cuda"
            }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("install_runtime");
    assert_eq!(inst["device"], "cuda");

    let sel_err = conn
        .request(
            "select_model",
            json!({ "family": "parakeet", "model": "missing-model" }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        sel_err,
        RemoteError::Request {
            code: Some(ref c),
            ..
        } if c == "not_found"
    ));

    let sel_ok = conn
        .request(
            "select_model",
            json!({
                "family": "parakeet",
                "model": "parakeet-v3",
                "device": "cpu"
            }),
            &[],
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("select_model");
    assert_eq!(sel_ok["engine"]["model"], "parakeet-v3");

    let recorded = controller.calls.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "configure_runtime:parakeet:parakeet-v3:Some(\"cpu\"):Some(\"fr\")",
            "model_catalog",
            "download_model:parakeet:parakeet-v2",
            "install_runtime:parakeet:parakeet-v3:cuda",
            "select_model:parakeet:missing-model:None",
            "select_model:parakeet:parakeet-v3:Some(\"cpu\")",
        ]
    );

    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn loopback_tls_performance_benchmark_round_trip_and_request_headroom() {
    use std::time::Instant;

    let host = start_test_host("PerfHost", loaded_fake_backend("bench"), None, None).await;
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect");

    // 10 seconds of deterministic 16 kHz mono audio (160,000 samples -> 320 KB PCM16 LE frame).
    let samples_10s: Vec<f32> = (0..160_000)
        .map(|i| ((i as f32 * 0.05).sin()) * 0.25)
        .collect();

    // Warm-up both request paths so TLS buffers & worker threads are primed.
    let _ = conn
        .request("describe", json!({}), &[], Some(Duration::from_secs(5)))
        .await
        .expect("warmup describe");
    let _ = conn
        .transcribe(&samples_10s, Some("en"), &[], Some(Duration::from_secs(10)))
        .await
        .expect("warmup transcribe");

    const RUNS: usize = 5;

    // Measure `remote_request_ms`: empty/lightweight request round-trip over loopback TLS WS.
    let mut request_ms = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let t0 = Instant::now();
        let desc = conn
            .request("describe", json!({}), &[], Some(Duration::from_secs(5)))
            .await
            .expect("describe");
        assert_eq!(desc["available"], true);
        request_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    request_ms.sort_by(|a, b| a.total_cmp(b));
    let remote_request_ms = request_ms[RUNS / 2];

    // Measure `remote_round_trip_ms`: 10 s audio frame transfer + transcription over loopback TLS WS.
    let mut round_trip_ms = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let t0 = Instant::now();
        let reply = conn
            .transcribe(&samples_10s, Some("en"), &[], Some(Duration::from_secs(10)))
            .await
            .expect("transcribe 10s");
        assert!(
            reply["text"]
                .as_str()
                .unwrap_or("")
                .contains("160000 samples"),
            "unexpected transcript: {reply}"
        );
        round_trip_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    round_trip_ms.sort_by(|a, b| a.total_cmp(b));
    let remote_round_trip_ms = round_trip_ms[RUNS / 2];

    // Assert generous yet meaningful headroom under debug/CI load.
    assert!(
        remote_request_ms < 500.0,
        "remote_request_ms p50 exceeded headroom: {remote_request_ms:.2} ms"
    );
    assert!(
        remote_round_trip_ms < 2000.0,
        "remote_round_trip_ms p50 exceeded headroom: {remote_round_trip_ms:.2} ms"
    );

    conn.close();
    host.stop().await;
}

struct TestDecoder;

impl ow_remote::file_decode::MediaDecoder for TestDecoder {
    fn probe(&self, path: &std::path::Path) -> Result<(f64, u32, u16), String> {
        assert!(path.exists());
        assert_ne!(path.file_name().unwrap(), "take.flac");
        Ok((2., 44100, 2))
    }

    fn decode(
        &self,
        path: &std::path::Path,
        cancel: &ow_engine::CancellationToken,
        window: &mut ow_remote::file_decode::WindowSink<'_>,
    ) -> Result<f64, String> {
        assert!(path.exists());
        for offset in 0..4 {
            cancel.check().map_err(|e| e.to_string())?;
            window(offset as f64 / 2., &vec![0.2; 8000])?;
        }
        Ok(2.)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paired_file_decoder_transfers_pages_and_scopes_sessions_to_the_device() {
    use ow_remote::file_decode::{FileDecodeService, transcribe_file};
    use sha2::{Digest, Sha256};
    let backend = loaded_fake_backend("word");
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.file_decode = Some(Arc::new(FileDecodeService::new(Arc::new(TestDecoder))));
    let host = RemoteHostServer::start(cfg, backend.clone()).await.unwrap();
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, Default::default())
        .await
        .unwrap();
    assert_eq!(conn.ready()["capabilities"]["file_decode"], true);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("take.flac");
    let data = vec![0x89u8; ow_remote::wire::RECORD_CHUNK_BYTES + 3];
    std::fs::write(&path, &data).unwrap();
    let opts = TranscribeOptions {
        language: Some("en".into()),
        ..Default::default()
    };
    let (text, duration) = transcribe_file(&conn, &path, &opts, |_| {}).await.unwrap();
    assert_eq!(duration, 2.);
    assert_eq!(text.matches("word (en, 8000 samples)").count(), 4);
    let (pairing2, token2) = pair_client_with_code(&host).await;
    let other = RemoteConnection::connect(&pairing2, &token2, Default::default())
        .await
        .unwrap();
    let data = b"odd";
    let sha = ow_remote::wire::hex_encode_lower(&Sha256::digest(data));
    let mut fields = json!({"filename":"../take.flac","size":3,"sha256":sha,"mode":"windows"});
    assert!(
        conn.request("file_decode_begin", fields.clone(), &[], None)
            .await
            .is_err()
    );
    fields["filename"] = json!("take.flac");
    let begin = conn
        .request("file_decode_begin", fields.clone(), &[], None)
        .await
        .unwrap();
    let mut header = json!({"upload_id":begin["upload_id"],"offset":0});
    assert!(
        conn.request("file_decode_finish", header.clone(), &[], None)
            .await
            .is_err()
    );
    assert!(
        other
            .request("file_decode_put", header.clone(), data, None)
            .await
            .is_err()
    );
    assert_eq!(
        other
            .request("file_decode_abort", header.clone(), &[], None)
            .await
            .unwrap()["aborted"],
        false
    );
    let put = conn
        .request("file_decode_put", header.clone(), data, None)
        .await
        .unwrap();
    assert_eq!(put["complete"], true);
    let repeated = conn
        .request("file_decode_put", header.clone(), data, None)
        .await
        .unwrap();
    assert_eq!(repeated["resume"], true);
    assert_eq!(repeated["received"], 3);
    let page = conn
        .request("file_decode_finish", header.clone(), &[], None)
        .await
        .unwrap();
    assert_eq!(page["total_windows"], 4);
    assert_eq!(page["windows"].as_array().unwrap().len(), 3);
    assert_eq!(page["eof"], false);
    header["window_offset"] = page["next_index"].clone();
    let tail = conn
        .request("file_decode_finish", header.clone(), &[], None)
        .await
        .unwrap();
    assert_eq!(tail["eof"], true);
    assert_eq!(tail["windows"][0]["offset_s"], 1.5);
    assert!(
        conn.request("file_decode_finish", header.clone(), &[], None)
            .await
            .is_err()
    );
    fields["mode"] = json!("probe");
    for action in ["probe", "abort", "bad-hash"] {
        let upload = conn
            .request("file_decode_begin", fields.clone(), &[], None)
            .await
            .unwrap();
        let header = json!({"upload_id":upload["upload_id"],"offset":0});
        if action == "abort" {
            assert_eq!(
                conn.request("file_decode_abort", header.clone(), &[], None)
                    .await
                    .unwrap()["aborted"],
                true
            );
        } else {
            let chunk = if action == "probe" { data } else { b"bad" };
            conn.request("file_decode_put", header.clone(), chunk, None)
                .await
                .unwrap();
            let reply = conn
                .request("file_decode_finish", header.clone(), &[], None)
                .await;
            if action == "probe" {
                assert_eq!(reply.unwrap()["channels"], 2);
            } else {
                assert!(reply.unwrap_err().to_string().contains("hash mismatch"));
            }
        }
        assert_eq!(
            conn.request("file_decode_abort", header, &[], None)
                .await
                .unwrap()["aborted"],
            false
        );
    }
    other.close();
    conn.close();
    host.stop().await;
}

#[tokio::test]
async fn walkthrough_copies_resume_over_tls_and_keep_the_last_valid_version() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("local");
    let id = "2026-12-25_09-30-00";
    let dir = local.join(id);
    fs::create_dir_all(&dir).unwrap();
    let document = json!({"started_at":"2026-12-25T09:30:00","number":17,
        "sections":[{"shot":"shot-1.png","text":"Choose the printer"}]});
    fs::write(dir.join("walkthrough.json"), document.to_string()).unwrap();
    fs::write(dir.join("walkthrough.md"), "# Print a page").unwrap();
    let shot = vec![27u8; 1_048_576 + 432];
    fs::write(dir.join("shot-1.png"), &shot).unwrap();
    for private in [
        "draft.json",
        "owner.json",
        "audio.wav",
        "walkthrough_meta.json",
        ".hidden.json",
    ] {
        fs::write(dir.join(private), b"private").unwrap();
    }
    let sync = ManualRecordSync::new();
    assert!(sync.prepare_walkthrough(&local, id).is_err());
    fs::remove_file(dir.join("draft.json")).unwrap();
    let payload = sync.prepare_walkthrough(&local, id).unwrap();
    assert!(payload.attachments.is_empty());
    assert_eq!(payload.manifest["files"].as_object().unwrap().len(), 3);
    let root = tmp.path().join("remote");
    let store = Arc::new(HostRecordStore::on_disk(root.clone()));
    let host = start_test_host(
        "Studio",
        loaded_fake_backend("ok"),
        Some(store.clone()),
        None,
    )
    .await;
    host.set_keep_records(true);
    let (pairing, token) = pair_client_with_code(&host).await;
    let conn = RemoteConnection::connect(&pairing, &token, Default::default())
        .await
        .unwrap();
    assert_eq!(conn.ready()["capabilities"]["walkthrough_records"], true);
    let total = payload.manifest["files"]
        .as_object()
        .unwrap()
        .values()
        .map(|s| s.as_u64().unwrap())
        .sum::<u64>()
        + serde_json::to_vec(&payload.manifest).unwrap().len() as u64;
    let fields = json!({"kind":"walkthrough","record_id":id});
    let begin = json!({"kind":"walkthrough","record_id":id,"bytes":total,"files":4});
    conn.request("records_begin", begin.clone(), &[], None)
        .await
        .unwrap();
    let part = json!({"kind":"walkthrough","record_id":id,"name":"files/shot-1.png","offset":0,
        "size":shot.len(),"sha256":ow_remote::sha256_bytes(&shot)});
    conn.request("records_put", part, &shot[..1234], None)
        .await
        .unwrap();
    let resumed = conn
        .request("records_begin", begin, &[], None)
        .await
        .unwrap();
    assert_eq!(resumed["received"]["files/shot-1.png"], 1234);
    let result = sync.upload_over_connection(&conn, &payload).await.unwrap();
    assert_eq!(result["files"], 3);
    let data = conn
        .request(
            "records_list",
            json!({"kind":"walkthrough","query":"PRINTER"}),
            &[],
            None,
        )
        .await
        .unwrap();
    assert_eq!(data["records"][0]["title"], "Print a page");
    assert_eq!(data["records"][0]["shot_count"], 1);
    assert_eq!(data["records"][0]["number"], 17);
    let owner = store.usage().keys().next().unwrap().clone();
    let folder = root
        .join("stored/walkthrough/devices")
        .join(&owner)
        .join(id);
    assert_eq!(fs::read(folder.join("shot-1.png")).unwrap(), shot);
    assert!(!folder.join("audio.wav").exists());
    let (other, key) = pair_client_with_code(&host).await;
    let guest = RemoteConnection::connect(&other, &key, Default::default())
        .await
        .unwrap();
    assert_eq!(
        guest
            .request("records_list", fields.clone(), &[], None)
            .await
            .unwrap()["records"],
        json!([])
    );
    assert!(
        guest
            .request("records_open", fields.clone(), &[], None)
            .await
            .is_err()
    );
    guest.close();
    let mut change = payload.manifest.clone();
    change["update"] = json!(true);
    for (name, bytes) in [
        ("walkthrough.json", "[]"),
        ("../escape.png", "bad"),
        ("draft.json", "{}"),
        ("audio.wav", "bad"),
    ] {
        let mut bad = change.clone();
        bad["files"][format!("files/{name}")] = json!(bytes.len());
        let files = if name.contains("..") {
            BTreeMap::new()
        } else {
            BTreeMap::from([(format!("files/{name}"), bytes.as_bytes().to_vec())])
        };
        let update = sync
            .prepare_manual_upload("walkthrough", id, bad, files, false)
            .unwrap();
        assert!(sync.upload_over_connection(&conn, &update).await.is_err());
        assert_eq!(
            fs::read_to_string(folder.join("walkthrough.json")).unwrap(),
            document.to_string()
        );
        conn.request("records_abort", fields.clone(), &[], None)
            .await
            .unwrap();
    }
    let changed = b"# Revised";
    change["files"]["files/walkthrough.md"] = json!(changed.len());
    let update = sync
        .prepare_manual_upload(
            "walkthrough",
            id,
            change,
            BTreeMap::from([("files/walkthrough.md".into(), changed.to_vec())]),
            false,
        )
        .unwrap();
    sync.upload_over_connection(&conn, &update).await.unwrap();
    let restored = HostRecordStore::on_disk(root);
    assert_eq!(restored.usage()[&owner].count, 1);
    assert_eq!(fs::read(folder.join("walkthrough.md")).unwrap(), changed);
    let opened = conn
        .request("records_open", fields.clone(), &[], None)
        .await
        .unwrap();
    assert_eq!(opened["files"][0]["name"], "record.json");
    assert_eq!(opened["files"].as_array().unwrap().len(), 4);
    assert_eq!(
        conn.request("records_delete", fields, &[], None)
            .await
            .unwrap()["deleted"],
        true
    );
    assert!(!folder.exists());
    assert!(dir.join("walkthrough.json").is_file());
    conn.close();
    host.stop().await;
}

#[path = "integration/streams.rs"]
mod streams;

#[tokio::test]
async fn disconnected_recording_grace_belongs_to_the_same_paired_device_and_take() {
    let host = start_test_host("Studio", loaded_fake_backend("ok"), None, None).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let (other, other_token) = pair_client_with_code(&host).await;
    let options = RemoteConnectOptions {
        reports_recording: true,
        ..Default::default()
    };
    let id = "0123456789abcdef0123456789abcdef";
    let conn = RemoteConnection::connect(&pair, &token, options.clone())
        .await
        .unwrap();
    conn.recording_activity("recording_begin", id)
        .await
        .unwrap();
    conn.close();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !host.update_status().reconnecting_recording {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(host.update_status().active_recordings, 0);
    assert!(host.prepare_update().get("reason").is_some());

    let second = RemoteConnection::connect(&other, &other_token, options.clone())
        .await
        .unwrap();
    second
        .recording_activity("recording_begin", id)
        .await
        .unwrap();
    second
        .recording_activity("recording_end", id)
        .await
        .unwrap();
    assert!(host.update_status().reconnecting_recording);
    let back = RemoteConnection::connect(&pair, &token, options)
        .await
        .unwrap();
    back.recording_activity("recording_begin", "11111111111111111111111111111111")
        .await
        .unwrap();
    assert!(host.update_status().reconnecting_recording);
    back.recording_activity("recording_begin", id)
        .await
        .unwrap();
    assert!(!host.update_status().reconnecting_recording);
    assert!(host.prepare_update().get("reason").is_some());
    back.recording_activity("recording_end", id).await.unwrap();
    assert!(host.prepare_update().get("token").is_some());
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_abandons_the_reply_while_the_host_keeps_decoding() {
    let speech = loaded_fake_backend("");
    let entered = Arc::new(tokio::sync::Notify::new());
    let decoding = entered.clone();
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    speech.set_responder(move |samples, _| {
        let text = if samples.len() == 1600 {
            decoding.notify_one();
            wait.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            "stale result"
        } else {
            "next recording"
        };
        Ok(Transcript {
            text: text.into(),
            ..Default::default()
        })
    });
    let host = start_test_host("Studio", speech.clone(), None, None).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let remote = Arc::new(RemoteSpeechBackend::new(pair, token));
    let generation = remote.connect().unwrap().generation;
    let cancel = ow_engine::CancellationSource::new();
    let options = TranscribeOptions {
        cancel: cancel.token(),
        ..Default::default()
    };
    let client = remote.clone();
    let pending =
        tokio::task::spawn_blocking(move || client.transcribe(&[0.2; 1600], &options, None));
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), pending)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ow_engine::EngineError::Canceled)));
    release.send(()).unwrap();
    let next = remote
        .transcribe(&[0.2; 3200], &Default::default(), None)
        .unwrap();
    assert_eq!(next.text, "next recording");
    assert_eq!(remote.runtime_info().generation, generation);
    assert_eq!(speech.transcribe_calls(), 2);
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_retries_only_explicit_refusals_and_cancel_interrupts_backoff() {
    let speech = loaded_fake_backend("");
    let entered = Arc::new(tokio::sync::Notify::new());
    let decoding = entered.clone();
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    speech.set_responder(move |samples, _| {
        match samples.len() {
            160 => {
                decoding.notify_one();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap();
            }
            320 => {
                return Err(ow_engine::EngineError::Inference(
                    "busy after decode".into(),
                ));
            }
            _ => {}
        }
        Ok(Transcript {
            text: format!("heard {}", samples.len()),
            ..Default::default()
        })
    });
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.max_active_jobs = 1;
    cfg.max_queued_jobs = 0;
    let host = RemoteHostServer::start(cfg, speech.clone()).await.unwrap();
    let (pair, token) = pair_client_with_code(&host).await;
    let other = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    let remote = Arc::new(RemoteSpeechBackend::new(pair, token));
    let info = remote.connect().unwrap();
    let mut activity = remote.audio_updates();
    let mark = remote.timing_mark();
    let blocker = tokio::spawn(async move {
        other
            .transcribe(&[0.2; 160], None, &[], None)
            .await
            .unwrap();
    });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    let submit = |cancel| {
        let remote = remote.clone();
        tokio::task::spawn_blocking(move || {
            remote.transcribe(
                &[0.2; 1600],
                &TranscribeOptions {
                    cancel,
                    ..Default::default()
                },
                None,
            )
        })
    };

    let cancel = ow_engine::CancellationSource::new();
    let canceled = submit(cancel.token());
    tokio::time::timeout(
        Duration::from_secs(2),
        activity.wait_for(|a| a.activity().waiting_for_room),
    )
    .await
    .unwrap()
    .unwrap();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(850), canceled)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ow_engine::EngineError::Canceled)));
    assert!(!remote.timing_mark().activity().busy);
    assert_eq!(remote.timing_since(mark).requests, 0);

    let next = submit(ow_engine::CancellationToken::none());
    tokio::time::timeout(
        Duration::from_secs(2),
        activity.wait_for(|a| a.activity().waiting_for_room),
    )
    .await
    .unwrap()
    .unwrap();
    release.send(()).unwrap();
    blocker.await.unwrap();
    let heard = next.await.unwrap().unwrap();
    assert_eq!(heard.text, "heard 1600");
    assert_eq!(remote.runtime_info().generation, info.generation);
    assert_eq!(speech.transcribe_calls(), 2);
    let timing = remote.timing_since(mark);
    assert_eq!(timing.requests, 1);
    assert!(timing.network_s.is_some());
    assert!(!remote.timing_mark().activity().waiting_for_room);

    // A decoder error containing "busy" means work started. Never resend it.
    let result = remote.transcribe(&[0.2; 320], &Default::default(), None);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("busy after decode")
    );
    assert_eq!(speech.transcribe_calls(), 3);
    assert_eq!(remote.timing_since(mark).requests, 1);
    host.stop().await;
}
