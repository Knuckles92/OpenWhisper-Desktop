//! Non-interactive performance budget benchmarks for `ow-remote` (`tools/perf/budgets.json`).
//!
//! Benchmarks real loopback TLS WebSocket round-trips:
//! - `remote_round_trip_ms`: 10 s 16 kHz mono audio (`160_000` samples -> 320 KB PCM16 LE frame)
//!   encoded, sent over TLS WebSocket, decoded by `FakeSpeechBackend`, and returned
//! - `remote_request_ms`: control request without audio (`describe`)

use std::sync::Arc;
use std::time::{Duration, Instant};

use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend, TranscribeOptions};
use ow_engine::{Transcript, TranscriptSegment};
use ow_remote::client::{RemoteClient, RemoteConnectOptions, RemoteConnection};
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::tls::HostIdentity;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats_ms(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    (percentile(samples, 0.50), percentile(samples, 0.95))
}

#[tokio::test]
async fn perf_budgets_remote_tls_round_trip_10s_audio() {
    let backend = Arc::new(FakeSpeechBackend::new());
    backend
        .load_model(ModelLoadConfig {
            model_key: "parakeet-v3".into(),
            model_label: "Parakeet TDT 0.6B v3".into(),
            ..ModelLoadConfig::default()
        })
        .expect("load fake model");
    backend.set_responder(|samples: &[f32], _opts: &TranscribeOptions| {
        let secs = samples.len() as f64 / 16_000.0;
        let text = format!("Remote perf transcript ({} samples)", samples.len());
        Ok(Transcript {
            text: text.clone(),
            words: Vec::new(),
            segments: vec![TranscriptSegment {
                text,
                start_s: 0.0,
                end_s: secs,
            }],
            audio_processed_s: secs,
        })
    });

    let identity = HostIdentity::generate("OpenWhisper", "PerfHost").expect("cert");
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "PerfHost", identity);
    cfg.addresses = vec!["127.0.0.1".into()];
    let host = RemoteHostServer::start(cfg, backend as Arc<dyn SpeechBackend>)
        .await
        .expect("start remote host");

    host.code_pairing()
        .open_with_code("135790".into(), Duration::from_secs(60));
    let client = RemoteClient::default();
    let paired = client
        .pair_with_code("127.0.0.1", host.port(), "135790", "PerfClient")
        .await
        .expect("pair");
    let token = paired.token.clone();
    let pairing = paired.into_client_pairing("127.0.0.1", host.port());

    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .expect("connect TLS WS");

    // 10 s mono 16 kHz audio (`bench_dictation_overhead.py` remote case).
    let pcm_10s: Vec<f32> = (0..160_000)
        .map(|i| ((i as f32) * 0.04).sin() * 0.25)
        .collect();

    // Warm-up requests.
    let _ = conn.describe().await.expect("warmup describe");
    let _ = conn
        .transcribe(&pcm_10s, Some("en"), &[], None)
        .await
        .expect("warmup transcribe");

    let iterations = if cfg!(debug_assertions) { 5 } else { 15 };
    let mut req_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let desc = conn.describe().await.expect("describe");
        assert!(desc.is_object());
        req_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut rt_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let res = conn
            .transcribe(&pcm_10s, Some("en"), &[], None)
            .await
            .expect("transcribe 10s");
        assert!(
            res["text"]
                .as_str()
                .is_some_and(|s| s.contains("160000 samples"))
        );
        rt_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    conn.close();
    host.stop().await;

    let (req_p50, req_p95) = stats_ms(&mut req_ms);
    let (rt_p50, rt_p95) = stats_ms(&mut rt_ms);
    eprintln!(
        "[PERF] remote_tls_ws (10s PCM16 loopback): remote_round_trip_ms p50={rt_p50:.3}ms p95={rt_p95:.3}ms | remote_request_ms p50={req_p50:.3}ms p95={req_p95:.3}ms"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            rt_p50 < 100.0,
            "remote_round_trip_ms release p50 regressed: {rt_p50:.3} ms"
        );
        assert!(
            req_p50 < 25.0,
            "remote_request_ms release p50 regressed: {req_p50:.3} ms"
        );
    }
    #[cfg(debug_assertions)]
    {
        assert!(
            rt_p50 < 1_000.0,
            "remote_round_trip_ms debug p50 regressed: {rt_p50:.3} ms"
        );
    }
}
