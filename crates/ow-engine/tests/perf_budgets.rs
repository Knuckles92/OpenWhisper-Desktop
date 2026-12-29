//! Non-interactive performance budget benchmarks for `ow-engine` (`tools/perf/budgets.json`).
//!
//! Benchmarks cloud speech multipart upload over a real loopback HTTP/1.1 server:
//! - `api_upload_ms`: warm steady upload of 10 s 16 kHz audio via `OpenAiCompatibleBackend`
//! - `api_upload_cold_ms`: cold upload including fresh backend construction & fresh TCP connection

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ow_engine::backend::{SpeechBackend, TranscribeOptions};
use ow_engine::cloud::{
    CloudEndpointConfig, CloudTransport, HttpRequest, HttpResponse, OpenAiCompatibleBackend,
};
use ow_engine::{CancellationToken, EngineError};

fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats_ms(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    (percentile(samples, 0.50), percentile(samples, 0.95))
}

struct LoopbackServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let body = br#"{"text":"Loopback cloud upload benchmark transcript.","duration":10.0,"segments":[{"start":0.0,"end":10.0,"text":"Loopback cloud upload benchmark transcript."}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );

            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                        let mut content_len: usize = 0;
                        let mut line = String::new();
                        loop {
                            line.clear();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            if line == "\r\n" || line == "\n" {
                                break;
                            }
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        if content_len > 0 {
                            let mut sink = vec![0u8; content_len];
                            let _ = reader.read_exact(&mut sink);
                        }
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(body);
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct LoopbackHttpTransport {
    addr: SocketAddr,
}

fn cloud_err(message: impl Into<String>) -> EngineError {
    EngineError::CloudApi {
        status: None,
        code: None,
        message: message.into(),
    }
}

impl CloudTransport for LoopbackHttpTransport {
    fn send(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, EngineError> {
        cancel.check()?;
        let mut stream =
            TcpStream::connect(self.addr).map_err(|e| cloud_err(format!("connect: {e}")))?;
        let _ = stream.set_nodelay(true);
        let path = request
            .url
            .split_once("://")
            .and_then(|(_, rest)| rest.find('/').map(|idx| &rest[idx..]))
            .unwrap_or("/v1/audio/transcriptions");

        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            request.method,
            path,
            self.addr,
            request.body.len()
        );
        for (k, v) in &request.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");

        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&request.body))
            .and_then(|()| stream.flush())
            .map_err(|e| cloud_err(format!("write: {e}")))?;

        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .map_err(|e| cloud_err(format!("read: {e}")))?;
        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| cloud_err("malformed HTTP response"))?;
        let status_line = std::str::from_utf8(&raw[..sep])
            .ok()
            .and_then(|s| s.lines().next())
            .unwrap_or("");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(500);
        let body = raw[sep + 4..].to_vec();
        Ok(HttpResponse::json(status, body))
    }
}

#[test]
fn perf_budgets_api_upload_loopback() {
    let server = LoopbackServer::start();
    let base_url = format!("http://{}/v1", server.addr);

    // 10 s 16 kHz mono synthetic audio (160,000 f32 samples -> ~320 KB PCM16 WAV multipart upload).
    let pcm_10s: Vec<f32> = (0..160_000)
        .map(|i| ((i as f32) * 0.05).sin() * 0.25)
        .collect();

    let cfg = CloudEndpointConfig {
        base_url: base_url.clone(),
        api_key: Some("sk-bench-key".to_owned()),
        model: "whisper-1".to_owned(),
        ..CloudEndpointConfig::default()
    };

    // 1. Warm steady uploads (`api_upload_ms`).
    let warm_backend =
        OpenAiCompatibleBackend::new(LoopbackHttpTransport { addr: server.addr }, cfg.clone());
    // 1 warm-up call.
    let warm_tr = warm_backend
        .transcribe(&pcm_10s, &TranscribeOptions::default(), None)
        .expect("warmup upload");
    assert!(warm_tr.text.contains("Loopback cloud upload"));

    let iterations = if cfg!(debug_assertions) { 5 } else { 15 };
    let mut warm_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let tr = warm_backend
            .transcribe(&pcm_10s, &TranscribeOptions::default(), None)
            .expect("warm upload");
        assert!(!tr.text.is_empty());
        warm_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 2. Cold uploads (`api_upload_cold_ms`): fresh backend instantiation per request.
    let mut cold_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let cold_backend =
            OpenAiCompatibleBackend::new(LoopbackHttpTransport { addr: server.addr }, cfg.clone());
        let tr = cold_backend
            .transcribe(&pcm_10s, &TranscribeOptions::default(), None)
            .expect("cold upload");
        assert!(!tr.text.is_empty());
        cold_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let (warm_p50, warm_p95) = stats_ms(&mut warm_ms);
    let (cold_p50, cold_p95) = stats_ms(&mut cold_ms);
    eprintln!(
        "[PERF] api_upload_ms (10s WAV loopback): warm p50={warm_p50:.3}ms p95={warm_p95:.3}ms | cold p50={cold_p50:.3}ms p95={cold_p95:.3}ms"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            warm_p50 < 100.0,
            "api_upload_ms release p50 regressed: {warm_p50:.3} ms"
        );
        assert!(
            cold_p50 < 150.0,
            "api_upload_cold_ms release p50 regressed: {cold_p50:.3} ms"
        );
    }
    #[cfg(debug_assertions)]
    {
        assert!(
            warm_p50 < 1_000.0,
            "api_upload_ms debug p50 regressed: {warm_p50:.3} ms"
        );
    }
}
