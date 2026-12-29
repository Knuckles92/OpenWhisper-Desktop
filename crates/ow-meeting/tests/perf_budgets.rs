//! Non-interactive performance budget benchmarks for `ow-meeting` (`tools/perf/budgets.json`).
//!
//! Benchmarks the native in-process meeting agent loop (`NativeAgentCore`) talking over real
//! loopback HTTP SSE (`ReqwestLlmClient` -> local `axum` mock OpenAI-compatible SSE server):
//! - `agent_ttft_overhead_p95_ms`: budget `<= 50 ms` (time to first streamed activity/token)
//! - `agent_pass_overhead_p95_ms`: budget `<= 150 ms` (full tool-call + final-turn checkpoint pass)

use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use ow_ai::llm::client::{ReqwestLlmClient, TextLlmClient};
use ow_ai::llm::profiles::{LlmProtocol, TextLlmProfile};
use ow_meeting::agent::tools::DisabledReadSources;
use ow_meeting::agent::{
    ActivityTick, CheckpointPayload, MeetingAgentCore, MeetingToolHost, NativeAgentConfig,
    NativeAgentCore, PassBudgets, StoreToolHost,
};
use ow_meeting::state::{MeetingState, MeetingStateStore, StoredSegment};
use serde_json::{Value, json};
use tokio::net::TcpListener;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats_ms(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(|a, b| a.total_cmp(b));
    (percentile(samples, 0.50), percentile(samples, 0.95))
}

async fn mock_sse_chat_completions(Json(body): Json<Value>) -> Response {
    // Turn 1 (no tool message in history yet): emit a `patch_state` tool call over SSE.
    // Turn 2 (tool result present): emit final assistant text over SSE.
    let has_tool_result = body
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|msgs| {
            msgs.iter()
                .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        });

    let sse = if !has_tool_result {
        let args = json!({
            "ops": [{
                "op": "set_topic",
                "topic": "Performance Budgets",
                "evidence": ["sg_perf_1"]
            }]
        })
        .to_string();
        let chunk1 = json!({
            "id": "chatcmpl-perf-1",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_perf_1",
                        "type": "function",
                        "function": {
                            "name": "patch_state",
                            "arguments": args
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let chunk2 = json!({
            "id": "chatcmpl-perf-1",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 64, "completion_tokens": 24, "total_tokens": 88}
        });
        format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
    } else {
        let chunk1 = json!({
            "id": "chatcmpl-perf-2",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": "Updated meeting topic."},
                "finish_reason": null
            }]
        });
        let chunk2 = json!({
            "id": "chatcmpl-perf-2",
            "object": "chat.completion.chunk",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 96, "completion_tokens": 8, "total_tokens": 104}
        });
        format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
    };

    let mut resp = Response::new(Body::from(sse));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    resp
}

#[tokio::test]
async fn perf_budgets_agent_loop_ttft_and_pass_overhead() {
    let app = Router::new().route("/v1/chat/completions", post(mock_sse_chat_completions));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let profile = TextLlmProfile {
        id: "local_bench".to_owned(),
        name: "Loopback Benchmark LLM".to_owned(),
        kind: "self_hosted".to_owned(),
        base_url: Some(format!("http://{addr}/v1")),
        api_key_env: String::new(),
        builtin: false,
        model_metadata: None,
        protocol: LlmProtocol::Chat,
    };

    let client: Arc<dyn TextLlmClient> =
        Arc::new(ReqwestLlmClient::new().expect("reqwest llm client"));
    let core = NativeAgentCore::new(
        client,
        NativeAgentConfig {
            profile,
            api_key: String::new(),
            model: "bench-model".to_owned(),
            reasoning_level: None,
            budgets: PassBudgets::default(),
        },
    );

    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_agent_perf", "Agent Perf Benchmark"),
        None,
    ));
    let seg = StoredSegment {
        id: "sg_perf_1".to_owned(),
        seq: 1,
        start_s: 0.0,
        end_s: 3.0,
        text: "Let's review our latency budgets for the native agent loop.".to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    };
    store.append_segments(vec![seg.clone()]).expect("append");

    let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
        Arc::clone(&store),
        "meeting_agent",
        Arc::new(DisabledReadSources),
    ));

    let total_runs = if cfg!(debug_assertions) { 7 } else { 17 };
    let warmup_runs = 2;
    let mut ttft_ms = Vec::with_capacity(total_runs - warmup_runs);
    let mut pass_ms = Vec::with_capacity(total_runs - warmup_runs);

    for run_idx in 0..total_runs {
        let payload = CheckpointPayload {
            request_id: format!("req_{run_idx}"),
            state_snapshot: store.snapshot(),
            recent_segments: Vec::new(),
            new_segments: vec![seg.clone()],
            is_consolidation: false,
            is_polish: false,
            is_note_taker: false,
            note_adjustment: None,
            report_views: Vec::new(),
        };

        let first_tick_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let first_tick_cb = Arc::clone(&first_tick_at);
        let on_activity: Arc<dyn Fn(ActivityTick) + Send + Sync> =
            Arc::new(move |_tick: ActivityTick| {
                let mut slot = first_tick_cb.lock().expect("ttft lock");
                if slot.is_none() {
                    *slot = Some(Instant::now());
                }
            });

        let t0 = Instant::now();
        let res = core
            .run_pass(payload, Arc::clone(&host), Some(on_activity))
            .await;
        let dt_pass = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(res.ok, "agent pass failed: {:?}", res.error);
        assert!(res.tool_calls >= 1);

        let dt_ttft = first_tick_at
            .lock()
            .expect("ttft lock")
            .map_or(dt_pass, |t| t.duration_since(t0).as_secs_f64() * 1000.0);

        if run_idx >= warmup_runs {
            ttft_ms.push(dt_ttft);
            pass_ms.push(dt_pass);
        }
    }

    server_task.abort();

    let (ttft_p50, ttft_p95) = stats_ms(&mut ttft_ms);
    let (pass_p50, pass_p95) = stats_ms(&mut pass_ms);
    eprintln!(
        "[PERF] meeting_agent_loop (loopback SSE): agent_ttft_overhead_p95_ms={ttft_p95:.3}ms (p50={ttft_p50:.3}ms, budget<=50ms) | agent_pass_overhead_p95_ms={pass_p95:.3}ms (p50={pass_p50:.3}ms, budget<=150ms)"
    );

    #[cfg(not(debug_assertions))]
    {
        assert!(
            ttft_p95 <= 50.0,
            "agent_ttft_overhead_p95_ms exceeded 50 ms budget: {ttft_p95:.3} ms"
        );
        assert!(
            pass_p95 <= 150.0,
            "agent_pass_overhead_p95_ms exceeded 150 ms budget: {pass_p95:.3} ms"
        );
    }
    #[cfg(debug_assertions)]
    {
        assert!(
            ttft_p95 < 500.0,
            "agent_ttft_overhead_p95_ms debug ceiling exceeded: {ttft_p95:.3} ms"
        );
        assert!(
            pass_p95 < 1_000.0,
            "agent_pass_overhead_p95_ms debug ceiling exceeded: {pass_p95:.3} ms"
        );
    }
}
