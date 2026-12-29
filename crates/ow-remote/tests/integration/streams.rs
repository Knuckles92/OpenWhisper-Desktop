use super::*;
use ow_engine::backend::{LocalDecoder, ParakeetBackend};
use ow_engine::native_preview::StreamUpdate;
use ow_engine::{EngineError, EngineKind};
use ow_remote::wire::encode_audio;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Decoder {
    lengths: HashMap<u64, usize>,
    closed: Arc<AtomicUsize>,
    independent: bool,
}

impl LocalDecoder for Decoder {
    fn independent_streams(&self) -> bool {
        self.independent
    }
    fn runtime_version(&self) -> String {
        "test".into()
    }
    fn transcribe(&mut self, _: &[f32], _: Option<&str>) -> Result<Transcript, EngineError> {
        panic!("A streaming request went through offline transcription");
    }
    fn stream(
        &mut self,
        id: u64,
        peer_language: Option<&str>,
        samples: &[f32],
        begin: bool,
        finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        assert_eq!(std::thread::current().name(), Some("ow-speech"));
        assert_eq!(peer_language, Some("auto"));
        assert_eq!(begin, !self.lengths.contains_key(&id));
        let len = self.lengths.entry(id).or_default();
        *len += samples.len();
        Ok(StreamUpdate {
            committed: if finish {
                format!("heard {len}")
            } else {
                String::new()
            },
            tentative: if finish {
                String::new()
            } else {
                format!("pending {len}")
            },
            received_ms: (*len / 16) as i64,
            is_final: finish,
            utterances: self.independent.then(|| {
                vec![ow_engine::native_preview::StreamUtterance {
                    text: if finish {
                        format!("heard {len}")
                    } else {
                        format!("pending {len}")
                    },
                    is_final: finish,
                    end_s: *len as f64 / 16000.,
                    words: vec![],
                }]
            }),
        })
    }
    fn reset_stream(&mut self, id: u64) {
        assert!(self.lengths.remove(&id).is_some());
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

async fn streaming_host(independent: bool) -> (RemoteHostServer, Arc<AtomicUsize>) {
    let closed = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&closed);
    let backend = Arc::new(ParakeetBackend::with_factory(
        Arc::new(move |_| {
            Ok(Box::new(Decoder {
                lengths: HashMap::new(),
                closed: counter.clone(),
                independent,
            }))
        }),
        false,
    ));
    let (engine, key) = if independent {
        (EngineKind::Nemotron, "nemotron-3.5")
    } else {
        (EngineKind::TranscribeCpp, "parakeet-unified-en")
    };
    backend
        .load_model(ModelLoadConfig {
            engine,
            model_key: key.into(),
            ..Default::default()
        })
        .unwrap();
    let host = start_test_host("Studio", backend, None, None).await;
    (host, closed)
}

async fn push(conn: &RemoteConnection, count: usize, finish: bool) -> Value {
    let pcm = encode_audio(&vec![0.2; count]);
    conn.request(
        "stream",
        json!({"session":"same","language":"auto","finish":finish}),
        &pcm,
        None,
    )
    .await
    .unwrap()["events"][0]
        .clone()
}

async fn wait_closed(count: &AtomicUsize, expected: usize) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while count.load(Ordering::SeqCst) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), expected);
}

#[tokio::test]
async fn same_session_on_two_connections_is_independent_until_cancel_finish_or_disconnect() {
    let (host, closed) = streaming_host(true).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let a = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    let b = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    assert_eq!(a.ready()["engine"]["streaming"], true);
    assert_eq!(push(&a, 800, false).await["text"], "pending 800");
    assert_eq!(push(&b, 1600, false).await["text"], "pending 1600");
    assert_eq!(push(&a, 400, false).await["text"], "pending 1200");
    a.request("cancel_stream", json!({"session":"same"}), &[], None)
        .await
        .unwrap();
    wait_closed(&closed, 1).await;
    let last = push(&b, 0, true).await;
    assert_eq!(last["text"], "heard 1600");
    assert_eq!(last["final"], true);
    assert_eq!(last["end"], 0.1);
    assert!(last.get("id").is_none());
    wait_closed(&closed, 2).await;
    assert_eq!(push(&a, 16, false).await["text"], "pending 16");
    a.close();
    wait_closed(&closed, 3).await;
    b.close();
    host.stop().await;
}

#[tokio::test]
async fn remote_proxy_flushes_once_and_cannot_follow_a_replacement_connection() {
    let (host, closed) = streaming_host(false).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let remote = tokio::task::spawn_blocking(move || {
        let remote = RemoteSpeechBackend::new(pair, token);
        let generation = remote.connect().unwrap().generation;
        assert!(remote.capabilities().native_streaming);
        let mut s = remote.open_stream(generation).unwrap();
        assert_eq!(
            s.push(vec![0.3; 12000], false).unwrap().display(),
            "pending 12000"
        );
        let last = s.push(vec![0.3; 4000], true).unwrap();
        assert_eq!(last.display(), "heard 16000");
        assert_eq!(last.received_ms, 1000);
        assert!(last.is_final && s.push(vec![], true).is_err());
        let mut interrupted = remote.open_stream(generation).unwrap();
        interrupted.push(vec![0.3; 800], false).unwrap();
        remote.connect().unwrap();
        assert!(remote.open_stream(generation).is_none());
        assert!(matches!(
            interrupted.push(vec![0.3; 1600], true),
            Err(EngineError::Canceled)
        ));
        let mut fresh = remote
            .open_stream(remote.runtime_info().generation)
            .unwrap();
        assert_eq!(
            fresh.push(vec![0.3; 160], false).unwrap().display(),
            "pending 160"
        );
        drop(fresh);
        // The backend is still connected after dropping just the preview.
        assert!(remote.connected());
        remote
    })
    .await
    .unwrap();
    wait_closed(&closed, 3).await;
    drop(remote);
    host.stop().await;
}

#[tokio::test]
async fn stream_slots_are_released_without_closing_the_socket() {
    let (host, closed) = streaming_host(true).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let c = RemoteConnection::connect(&pair, &token, Default::default())
        .await
        .unwrap();
    let pcm = encode_audio(&[0.2; 160]);
    for key in 0..8 {
        c.request("stream", json!({"session":key.to_string()}), &pcm, None)
            .await
            .unwrap();
    }
    let err = c
        .request("stream", json!({"session":"extra"}), &pcm, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RemoteError::Request { ref message, .. } if message.contains("Too many"))
    );
    let reply = c
        .request("stream", json!({"session":"0","finish":true}), &[], None)
        .await
        .unwrap();
    assert_eq!(reply["events"][0]["text"], "heard 160");
    c.request("stream", json!({"session":"extra"}), &pcm, None)
        .await
        .unwrap();
    c.close();
    wait_closed(&closed, 9).await;
    host.stop().await;
}

#[tokio::test]
async fn offline_only_model_keeps_window_previews_without_advertising_a_stream() {
    let host = start_test_host("Studio", loaded_fake_backend("speech"), None, None).await;
    let (pair, token) = pair_client_with_code(&host).await;
    tokio::task::spawn_blocking(move || {
        let remote = RemoteSpeechBackend::new(pair, token);
        let generation = remote.connect().unwrap().generation;
        assert!(!remote.capabilities().native_streaming);
        assert!(remote.open_stream(generation).is_none());
        let preview = remote
            .preview(&[0.1; 160], &Default::default(), None)
            .unwrap();
        assert!(preview.text.contains("speech"));
    })
    .await
    .unwrap();
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_dictation_reclaims_its_host_after_an_explicit_reload_refusal() {
    let engine = loaded_fake_backend("recovered");
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let config = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    let updates = config.engine_updates.clone();
    let startup = updates.begin_reload();
    let host = RemoteHostServer::start(config, engine.clone())
        .await
        .unwrap();
    let discovery = host.discovery_engine_source();
    assert_eq!(host.desktop_update_status()["engine_ready"], false);
    assert_eq!(discovery()["available"], false);
    assert!(host.prepare_update().get("reason").is_some());
    drop(startup);
    assert_eq!(host.desktop_update_status()["engine_ready"], true);
    let (pair, token) = pair_client_with_code(&host).await;
    let remote = Arc::new(RemoteSpeechBackend::new(pair, token));
    let before = remote.connect().unwrap().generation;
    let options = TranscribeOptions {
        language: Some("es".into()),
        ..Default::default()
    };
    let recording = remote.reserve_recording(|_| {});
    assert!(
        !recording
            .prepare_decode(&options.cancel, true, |_| {})
            .unwrap()
    );
    let switching = updates.begin_reload();
    let rollback = updates.begin_reload();
    drop(switching);
    let samples = || vec![0.2; 1600];
    let refusal = remote.transcribe(&samples(), &options, None).unwrap_err();
    assert!(matches!(refusal, EngineError::RemoteReloading(_)));
    assert!(!remote.connected());
    assert_eq!(engine.transcribe_calls(), 0);
    tokio::time::timeout(Duration::from_secs(2), async {
        while host.update_status().active_recordings != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(rollback);
    assert_eq!(discovery()["available"], true);
    let result = recording
        .recover_refused_dictation(refusal, &options, samples, |_| {})
        .unwrap();
    assert_eq!(result.text, "recovered (es, 1600 samples)");
    assert_eq!(engine.transcribe_calls(), 1);
    assert!(remote.runtime_info().generation > before);
    assert_eq!(host.update_status().active_recordings, 1);
    assert!(
        recording
            .recover_refused_dictation(
                EngineError::RemoteReloading("again".into()),
                &options,
                || panic!("second retry"),
                |_| {}
            )
            .is_err()
    );
    drop(recording);
    remote.unload().unwrap();
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_never_replays_commands_lost_replies_or_audio_on_a_replacement_pairing() {
    let engine = loaded_fake_backend("first");
    let host = start_test_host("Studio", engine.clone(), None, None).await;
    let other = loaded_fake_backend("second");
    let second = start_test_host("Replacement", other.clone(), None, None).await;
    let replacement = pair_client_with_code(&second).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let remote = Arc::new(RemoteSpeechBackend::new(pair, token));
    remote.connect().unwrap();
    let options = TranscribeOptions::default();
    for (plain, err) in [
        (false, EngineError::RemoteReloading("refused".into())),
        (true, EngineError::Inference("lost reply".into())),
        (true, EngineError::Busy("engine_reloading".into())),
    ] {
        let recording = remote.reserve_recording(|_| {});
        recording
            .prepare_decode(&options.cancel, plain, |_| {})
            .unwrap();
        assert!(
            recording
                .recover_refused_dictation(
                    err,
                    &options,
                    || panic!("unsafe replay"),
                    |_| panic!("unexpected reconnect")
                )
                .is_err()
        );
    }
    let recording = remote.reserve_recording(|_| {});
    recording
        .prepare_decode(&options.cancel, true, |_| {})
        .unwrap();
    host.set_engine_settled(false);
    let refusal = remote.transcribe(&[0.2; 1600], &options, None).unwrap_err();
    assert!(matches!(refusal, EngineError::RemoteReloading(_)));
    remote.set_pairing(Some(replacement));
    remote.connect().unwrap();
    assert!(
        recording
            .recover_refused_dictation(
                refusal,
                &options,
                || panic!("sent audio to another pairing"),
                |_| {}
            )
            .is_err()
    );
    assert_eq!(engine.transcribe_calls(), 0);
    assert_eq!(other.transcribe_calls(), 0);
    drop(recording);
    remote.unload().unwrap();
    host.stop().await;
    second.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_or_superseded_take_cannot_send_late_audio_on_the_same_socket() {
    let (host, closed) = streaming_host(true).await;
    let (pair, token) = pair_client_with_code(&host).await;
    let remote = Arc::new(RemoteSpeechBackend::new(pair, token));
    let generation = remote.connect().unwrap().generation;
    let cancel = ow_engine::CancellationToken::none();

    let hold = host.prepare_update();
    let refused = remote.reserve_recording(|_| {});
    assert!(refused.prepare_decode(&cancel, true, |_| {}).is_err());
    assert!(host.cancel_update(hold["token"].as_str().unwrap()));
    let mut preview = remote.open_stream(generation).unwrap();
    assert!(matches!(
        preview.push(vec![0.2; 160], false),
        Err(EngineError::Canceled)
    ));
    assert!(matches!(
        remote.transcribe(&[0.2; 160], &Default::default(), None),
        Err(EngineError::Canceled)
    ));
    drop(refused);

    let first = remote.reserve_recording(|_| {});
    let mut old = remote.open_stream(generation).unwrap();
    assert_eq!(
        old.push(vec![0.3; 800], false).unwrap().display(),
        "pending 800"
    );
    assert_eq!(host.update_status().active_recordings, 1);
    drop(first);
    let second = remote.reserve_recording(|_| {});
    assert!(!second.prepare_decode(&cancel, true, |_| {}).unwrap());
    assert!(matches!(
        old.push(vec![0.3; 160], false),
        Err(EngineError::Canceled)
    ));
    drop(old);
    wait_closed(&closed, 1).await;
    let mut current = remote.open_stream(generation).unwrap();
    assert_eq!(
        current.push(vec![0.2; 320], true).unwrap().display(),
        "heard 320"
    );
    assert_eq!(host.update_status().active_recordings, 1);
    drop(second);
    remote.unload().unwrap();
    assert_eq!(host.update_status().active_recordings, 0);
    assert!(!host.update_status().reconnecting_recording);
    host.stop().await;
}
