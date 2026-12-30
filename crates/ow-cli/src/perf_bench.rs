//! `perf-bench [--out-dir <dir>] [--iterations <N>]` deterministic non-GUI benchmark suite.
//!
//! Emits `tools/perf/check_budgets.py`-compatible schema-1 JSON files for all automatable
//! non-GUI metrics in `tools/perf/budgets.json`:
//! - `history_refresh_100_ms`
//! - `meeting_state_runtime_write_ms`, `meeting_state_summary_patch_ms`, `meeting_state_card_edit_ms`
//! - `dictation_stop_overhead_ms`, `dictation_stop_journal_ms`, `dictation_stop_wav_save_ms`, `dictation_stop_convert_ms`
//! - `remote_round_trip_ms`, `remote_request_ms`
//! - `api_upload_ms`, `api_upload_cold_ms`
//! - `agent_ttft_overhead_p95_ms`, `agent_pass_overhead_p95_ms`
//! - `quit_transcribing_ms`, `quit_installing_ms`, `shutdown_s`
//! - `stop_to_result_p50_ms`, `stop_to_result_p95_ms`, `key_to_text_p50_ms`, `key_to_text_p95_ms`,
//!   `cancel_ms`, `restart_ms`, `peak_rss_mb` (from `workflow_smoke`).

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::post;
use ow_ai::llm::client::{ReqwestLlmClient, TextLlmClient};
use ow_ai::llm::profiles::builtin_profile;
use ow_audio::{JournalConfig, RecordingJournal, TARGET_SAMPLE_RATE_HZ, read_wav_as_16k_mono_f32};
use ow_core::{ShutdownPlan, ShutdownStep};
use ow_db::{Database, HistoryFilter, HistoryRepository, MeetingsRepository, NewHistoryEntry};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend, TranscribeOptions};
use ow_engine::cloud::{
    CloudEndpointConfig, CloudResponseFormat, OpenAiCompatibleBackend, ReqwestCloudTransport,
};
use ow_engine::scheduler::{ClaimGates, SpeechJob, SpeechLane, SpeechScheduler};
use ow_engine::{TARGET_SAMPLE_RATE, Transcript, TranscriptSegment};
use ow_meeting::agent::tools::DisabledReadSources;
use ow_meeting::agent::{
    CheckpointPayload, MeetingAgentCore, MeetingToolHost, NativeAgentConfig, NativeAgentCore,
    PassBudgets, StoreToolHost,
};
use ow_meeting::state::{
    ActorType, MeetingState, MeetingStateStore, StoredSegment, apply_single_op,
};
use ow_platform::process::CancelToken;
use ow_remote::client::{RemoteClient, RemoteConnectOptions, RemoteConnection};
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::tls::HostIdentity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::workflow_smoke::run_workflow_smoke_detailed;

const PERF_BENCH_USAGE: &str = "\
Usage: openwhisper-cli perf-bench [--out-dir <dir>] [--iterations <N>]

Run deterministic non-GUI benchmarks for all automatable metrics in tools/perf/budgets.json,
emit schema-1 JSON files compatible with tools/perf/check_budgets.py, and print a summary table.

Options:
  --out-dir <dir>       Directory to write <metric>.json files (default: out/perf).
  --iterations <N>      Measured iterations per benchmark (default: 5, range: 1..=100).
  -h, --help            Show this help message and exit.
";

const DEFAULT_ITERATIONS: usize = 5;
const MAX_ITERATIONS: usize = 100;

/// Parsed arguments for `perf-bench`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfBenchArgs {
    pub out_dir: PathBuf,
    pub iterations: usize,
}

/// Machine metadata embedded in schema-1 metric JSON files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineInfo {
    pub platform: String,
    pub os: String,
    pub cpu: String,
    pub logical_cores: usize,
    pub label: String,
}

/// One schema-1 benchmark metric record compatible with `tools/perf/check_budgets.py`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricRecord {
    pub schema: u32,
    pub metric: String,
    pub unit: String,
    pub samples: Vec<f64>,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
    pub commit: String,
    pub machine: MachineInfo,
    pub build: String,
    pub test: String,
    pub notes: String,
}

/// Budget comparison specification mirroring `tools/perf/budgets.json` + baseline references.
#[derive(Debug, Clone, Copy)]
struct BudgetSpec {
    metric: &'static str,
    statistic: &'static str,
    limit: Option<f64>,
    is_info: bool,
}

const KNOWN_BUDGETS: &[BudgetSpec] = &[
    BudgetSpec {
        metric: "history_refresh_100_ms",
        statistic: "p50",
        limit: Some(1.9),
        is_info: false,
    },
    BudgetSpec {
        metric: "meeting_state_runtime_write_ms",
        statistic: "p50",
        limit: Some(6.386),
        is_info: false,
    },
    BudgetSpec {
        metric: "meeting_state_summary_patch_ms",
        statistic: "p50",
        limit: Some(5.113),
        is_info: false,
    },
    BudgetSpec {
        metric: "meeting_state_card_edit_ms",
        statistic: "p50",
        limit: Some(5.638),
        is_info: false,
    },
    BudgetSpec {
        metric: "key_to_text_p95_ms",
        statistic: "p95",
        limit: Some(300.0),
        is_info: false,
    },
    BudgetSpec {
        metric: "agent_ttft_overhead_p95_ms",
        statistic: "p95",
        limit: Some(50.0),
        is_info: false,
    },
    BudgetSpec {
        metric: "agent_pass_overhead_p95_ms",
        statistic: "p95",
        limit: Some(150.0),
        is_info: false,
    },
    BudgetSpec {
        metric: "stop_to_result_p95_ms",
        statistic: "p50",
        limit: None,
        is_info: false,
    },
    BudgetSpec {
        metric: "dictation_stop_overhead_ms",
        statistic: "p50",
        limit: None,
        is_info: false,
    },
    BudgetSpec {
        metric: "remote_round_trip_ms",
        statistic: "p50",
        limit: None,
        is_info: false,
    },
    BudgetSpec {
        metric: "api_upload_ms",
        statistic: "p50",
        limit: None,
        is_info: false,
    },
];

/// Parse arguments after `perf-bench`.
pub fn parse_perf_bench_args(args: &[String]) -> Result<Option<PerfBenchArgs>, String> {
    let mut out_dir = PathBuf::from("out/perf");
    let mut iterations = DEFAULT_ITERATIONS;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--out-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--out-dir requires a directory path".to_owned())?;
                out_dir = PathBuf::from(val);
                i += 2;
            }
            "--iterations" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--iterations requires a positive integer".to_owned())?;
                let parsed: usize = val
                    .parse()
                    .map_err(|_| format!("invalid --iterations value '{val}'"))?;
                if parsed == 0 || parsed > MAX_ITERATIONS {
                    return Err(format!(
                        "--iterations must be between 1 and {MAX_ITERATIONS} (got {parsed})"
                    ));
                }
                iterations = parsed;
                i += 2;
            }
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }

    Ok(Some(PerfBenchArgs {
        out_dir,
        iterations,
    }))
}

/// Execute `openwhisper-cli perf-bench`.
pub fn run_perf_bench_command(args: &[String]) -> i32 {
    let parsed = match parse_perf_bench_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{PERF_BENCH_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli perf-bench: error: {msg}\n\n{PERF_BENCH_USAGE}");
            return 2;
        }
    };

    match run_perf_bench(&parsed.out_dir, parsed.iterations) {
        Ok(records) => {
            print!("{}", format_summary_table(&records));
            println!(
                "\nWrote {} schema-1 metric JSON files to {}",
                records.len(),
                parsed.out_dir.display()
            );
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli perf-bench: failed: {err}");
            1
        }
    }
}

/// Run all deterministic non-GUI benchmarks and write `<out_dir>/<metric>.json` schema-1 files.
pub fn run_perf_bench(out_dir: &Path, iterations: usize) -> Result<Vec<MetricRecord>, String> {
    if iterations == 0 || iterations > MAX_ITERATIONS {
        return Err(format!("iterations must be between 1 and {MAX_ITERATIONS}"));
    }

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("failed to create out_dir {}: {e}", out_dir.display()))?;

    let meta = BenchMeta::detect();
    let mut records = Vec::with_capacity(24);

    // 1. SQLite 100-card history refresh (`history_refresh_100_ms`)
    let history_samples = bench_history_refresh_100(iterations)?;
    records.push(meta.record(
        "history_refresh_100_ms",
        "ms",
        history_samples,
        "100-entry SQLite HistoryRepository::list query",
    ));

    // 2. Delta-patched ~739 KB meeting state writes (`meeting_state_*_ms`)
    let meeting = bench_meeting_state_writes(iterations)?;
    records.push(meta.record(
        "meeting_state_runtime_write_ms",
        "ms",
        meeting.runtime_ms,
        "~739 KB MeetingStateStore::update_runtime SQLite write",
    ));
    records.push(meta.record(
        "meeting_state_summary_patch_ms",
        "ms",
        meeting.summary_ms,
        "~739 KB MeetingStateStore::apply(set_rolling_summary) SQLite write",
    ));
    records.push(meta.record(
        "meeting_state_card_edit_ms",
        "ms",
        meeting.card_edit_ms,
        "~739 KB MeetingStateStore::apply(update_item) SQLite write",
    ));

    // 3. 30 s synthetic dictation stop overhead (`dictation_stop_*_ms`)
    let stop = bench_dictation_stop_30s(iterations)?;
    records.push(meta.record(
        "dictation_stop_overhead_ms",
        "ms",
        stop.total_ms,
        "30 s synthetic recording stop total (journal + WAV save + 16 kHz load)",
    ));
    records.push(meta.record(
        "dictation_stop_journal_ms",
        "ms",
        stop.journal_ms,
        "30 s synthetic RecordingJournal final write + flush",
    ));
    records.push(meta.record(
        "dictation_stop_wav_save_ms",
        "ms",
        stop.wav_ms,
        "30 s synthetic RecordingJournal::export_wav",
    ));
    records.push(meta.record(
        "dictation_stop_convert_ms",
        "ms",
        stop.convert_ms,
        "30 s synthetic WAV read & conversion to 16 kHz f32 windows",
    ));

    // 4. Loopback HTTP multipart cloud upload (`api_upload_ms`, `api_upload_cold_ms`)
    // Runs outside Tokio runtime because ReqwestCloudTransport uses reqwest::blocking::Client.
    let (api_warm_ms, api_cold_ms) = bench_api_upload(iterations)?;
    records.push(meta.record(
        "api_upload_ms",
        "ms",
        api_warm_ms,
        "Pooled ReqwestCloudTransport multipart upload to loopback HTTP",
    ));
    records.push(meta.record(
        "api_upload_cold_ms",
        "ms",
        api_cold_ms,
        "Fresh ReqwestCloudTransport multipart upload to loopback HTTP",
    ));

    // 5. Async benchmarks on a dedicated Tokio runtime:
    //    - Loopback TLS remote transcription (`remote_round_trip_ms`, `remote_request_ms`)
    //    - NativeAgentCore + loopback SSE (`agent_ttft_overhead_p95_ms`, `agent_pass_overhead_p95_ms`)
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))?;

    let (remote_rt_ms, remote_req_ms, agent_ttft_ms, agent_pass_ms) = rt.block_on(async {
        let (rrt, rreq) = bench_remote_loopback_tls(iterations).await?;
        let (ttft, pass) = bench_agent_loopback_sse(iterations).await?;
        Ok::<_, String>((rrt, rreq, ttft, pass))
    })?;

    records.push(meta.record(
        "remote_round_trip_ms",
        "ms",
        remote_rt_ms,
        "10 s audio frame transfer + transcription over loopback TLS WS",
    ));
    records.push(meta.record(
        "remote_request_ms",
        "ms",
        remote_req_ms,
        "Empty describe request round-trip over loopback TLS WS",
    ));
    records.push(meta.record(
        "agent_ttft_overhead_p95_ms",
        "ms",
        agent_ttft_ms,
        "NativeAgentCore time-to-first-token overhead over loopback SSE",
    ));
    records.push(meta.record(
        "agent_pass_overhead_p95_ms",
        "ms",
        agent_pass_ms,
        "NativeAgentCore full 2-turn pass overhead over loopback SSE",
    ));

    // 6. ShutdownPlan cancellation timings (`quit_transcribing_ms`, `quit_installing_ms`, `shutdown_s`)
    let shutdown = bench_shutdown_plan(iterations)?;
    records.push(meta.record(
        "quit_transcribing_ms",
        "ms",
        shutdown.quit_tx_ms,
        "ShutdownPlan cancellation while SpeechScheduler job is active",
    ));
    records.push(meta.record(
        "quit_installing_ms",
        "ms",
        shutdown.quit_inst_ms,
        "ShutdownPlan cancellation while component install stream is active",
    ));
    records.push(meta.record(
        "shutdown_s",
        "s",
        shutdown.shutdown_secs,
        "ShutdownPlan::execute_with total duration across quit scenarios",
    ));

    // 7. Synthetic end-to-end dictation workflow (`workflow_smoke`)
    let smoke = run_workflow_smoke_detailed(iterations)?;
    records.push(meta.record(
        "stop_to_result_p50_ms",
        "ms",
        smoke.stop_to_result_ms.clone(),
        "workflow_smoke per-cycle stop-to-transcript latency",
    ));
    records.push(meta.record(
        "stop_to_result_p95_ms",
        "ms",
        vec![smoke.stop_to_result_p95_ms],
        "workflow_smoke stop-to-transcript p95",
    ));
    records.push(meta.record(
        "key_to_text_p50_ms",
        "ms",
        smoke.key_to_text_ms.clone(),
        "workflow_smoke per-cycle stop-to-paste latency",
    ));
    records.push(meta.record(
        "key_to_text_p95_ms",
        "ms",
        smoke.key_to_text_ms,
        "workflow_smoke stop-to-paste latency (budget checked on p95)",
    ));
    records.push(meta.record(
        "cancel_ms",
        "ms",
        vec![smoke.cancel_ms],
        "workflow_smoke active dictation cancellation latency",
    ));
    records.push(meta.record(
        "restart_ms",
        "ms",
        vec![smoke.restart_ms],
        "workflow_smoke post-cancel restart decode latency",
    ));
    if let Some(rss_mb) = smoke.peak_rss_mb {
        records.push(meta.record(
            "peak_rss_mb",
            "MB",
            vec![rss_mb],
            "Process peak resident set size (OS sampled)",
        ));
    }

    // Write each metric to `<out_dir>/<metric>.json`
    for rec in &records {
        let path = out_dir.join(format!("{}.json", rec.metric));
        let json_str = serde_json::to_string_pretty(rec)
            .map_err(|e| format!("serialize {}: {e}", rec.metric))?;
        fs::write(&path, format!("{json_str}\n"))
            .map_err(|e| format!("write {}: {e}", path.display()))?;
    }

    Ok(records)
}

/// Render a clean human-readable summary table with p50, p95, max, and budget status.
#[must_use]
pub fn format_summary_table(records: &[MetricRecord]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<34} {:>10} {:>10} {:>10} {:<4} {:>10}  {}\n",
        "METRIC", "P50", "P95", "MAX", "UNIT", "BUDGET", "STATUS"
    ));
    out.push_str(&"-".repeat(94));
    out.push('\n');

    for rec in records {
        let spec = KNOWN_BUDGETS.iter().find(|b| b.metric == rec.metric);
        let (budget_str, status) = match spec {
            Some(b) if b.is_info => ("-".to_owned(), "INFO"),
            Some(b) => match b.limit {
                Some(limit) => {
                    let measured = match b.statistic {
                        "p95" => rec.p95,
                        "max" => rec.max,
                        _ => rec.p50,
                    };
                    let verdict = if measured <= limit { "PASS" } else { "MISS" };
                    (format!("<= {limit:.2}"), verdict)
                }
                None => ("ratio".to_owned(), "NO_REF"),
            },
            None => ("-".to_owned(), "INFO"),
        };

        out.push_str(&format!(
            "{:<34} {:>10.3} {:>10.3} {:>10.3} {:<4} {:>10}  {}\n",
            rec.metric, rec.p50, rec.p95, rec.max, rec.unit, budget_str, status
        ));
    }
    out
}

struct BenchMeta {
    commit: String,
    machine: MachineInfo,
    build: String,
}

impl BenchMeta {
    fn detect() -> Self {
        let commit = std::process::Command::new("git")
            .args(["rev-parse", "--short=12", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_owned());

        let logical_cores = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);

        let machine = MachineInfo {
            platform: std::env::consts::OS.to_owned(),
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            cpu: std::env::consts::ARCH.to_owned(),
            logical_cores,
            label: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        };

        let build = if cfg!(debug_assertions) {
            "debug".to_owned()
        } else {
            "release".to_owned()
        };

        Self {
            commit,
            machine,
            build,
        }
    }

    fn record(&self, metric: &str, unit: &str, samples: Vec<f64>, notes: &str) -> MetricRecord {
        let p50 = linear_percentile(&samples, 50.0);
        let p95 = linear_percentile(&samples, 95.0);
        let max = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let max = if max.is_finite() { max } else { 0.0 };

        MetricRecord {
            schema: 1,
            metric: metric.to_owned(),
            unit: unit.to_owned(),
            samples,
            p50,
            p95,
            max,
            commit: self.commit.clone(),
            machine: self.machine.clone(),
            build: self.build.clone(),
            test: "openwhisper-cli perf-bench".to_owned(),
            notes: notes.to_owned(),
        }
    }
}

/// Linear interpolation percentile matching `tools/perf/perf_lib.py::percentile`.
#[must_use]
pub fn linear_percentile(values: &[f64], pct: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut ordered = values.to_vec();
    ordered.sort_by(f64::total_cmp);
    let rank = (pct / 100.0) * (ordered.len() - 1) as f64;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    ordered[low] + (ordered[high] - ordered[low]) * (rank - low as f64)
}

// ---------------------------------------------------------------------------
// 1. SQLite 100-card history refresh
// ---------------------------------------------------------------------------

fn bench_history_refresh_100(iterations: usize) -> Result<Vec<f64>, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let db = Database::open(tmp.path().join("perf_history.db")).map_err(|e| e.to_string())?;
    let repo = HistoryRepository::new(db);

    for i in 0..100 {
        repo.insert(NewHistoryEntry {
            id: Some(format!("hist_{i:03}")),
            raw_text: format!(
                "Dictation number {i} discussing release milestones and performance budgets."
            ),
            created_at: Some(
                format!("2026-10-03T12:{:02}:{:02}Z", i / 60, i % 60)
                    .parse()
                    .map_err(|e| format!("parse ts: {e}"))?,
            ),
            model: Some("parakeet-v3".to_owned()),
            ..NewHistoryEntry::default()
        })
        .map_err(|e| e.to_string())?;
    }

    let filter = HistoryFilter {
        limit: 100,
        ..HistoryFilter::default()
    };
    // Warmup
    let _ = repo.list(&filter).map_err(|e| e.to_string())?;

    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let page = repo.list(&filter).map_err(|e| e.to_string())?;
        if page.entries.len() != 100 {
            return Err(format!(
                "expected 100 history rows, got {}",
                page.entries.len()
            ));
        }
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(samples)
}

// ---------------------------------------------------------------------------
// 2. Delta-patched ~739 KB meeting state writes
// ---------------------------------------------------------------------------

struct MeetingStateSamples {
    runtime_ms: Vec<f64>,
    summary_ms: Vec<f64>,
    card_edit_ms: Vec<f64>,
}

fn bench_meeting_state_writes(iterations: usize) -> Result<MeetingStateSamples, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let db = Database::open(tmp.path().join("perf_meeting.db")).map_err(|e| e.to_string())?;
    let repo = Arc::new(MeetingsRepository::new(db));

    let mut big_state = MeetingState::new("m_perf", "Large Performance Benchmark Meeting");
    big_state.rolling_summary = "Summary baseline. ".repeat(40);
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
            apply_single_op(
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

    let store = MeetingStateStore::new(big_state, Some(Arc::clone(&repo)));
    store
        .ensure_persisted(None, Some("parakeet-v3"))
        .map_err(|e| e.to_string())?;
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
        .map_err(|e| e.to_string())?;

    // Warmup one write of each kind
    store.update_runtime(|s| {
        s.finalization.detail = "Warmup tick".to_owned();
    });

    let mut runtime_ms = Vec::with_capacity(iterations);
    for i in 0..iterations {
        let t0 = Instant::now();
        store.update_runtime(|s| {
            s.finalization.detail = format!("Runtime tick {i}");
        });
        runtime_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut summary_ms = Vec::with_capacity(iterations);
    for i in 0..iterations {
        let t0 = Instant::now();
        let res = store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({
                "op": "set_rolling_summary",
                "text": format!("Updated summary iteration {i}")
            })],
        );
        if !res.first().is_some_and(|r| r.ok) {
            return Err("meeting_state_summary_patch failed".to_owned());
        }
        summary_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let first_note_id = store
        .snapshot()
        .cards
        .get("user_notes")
        .and_then(|v| v.first())
        .map(|item| item.id.clone())
        .ok_or_else(|| "missing user_notes card item".to_owned())?;

    let mut card_edit_ms = Vec::with_capacity(iterations);
    for i in 0..iterations {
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
        if !res.first().is_some_and(|r| r.ok) {
            return Err("meeting_state_card_edit failed".to_owned());
        }
        card_edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    Ok(MeetingStateSamples {
        runtime_ms,
        summary_ms,
        card_edit_ms,
    })
}

// ---------------------------------------------------------------------------
// 3. 30 s synthetic dictation stop overhead (ow-audio)
// ---------------------------------------------------------------------------

struct DictationStopSamples {
    total_ms: Vec<f64>,
    journal_ms: Vec<f64>,
    wav_ms: Vec<f64>,
    convert_ms: Vec<f64>,
}

fn bench_dictation_stop_30s(iterations: usize) -> Result<DictationStopSamples, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let total_samples = 30 * TARGET_SAMPLE_RATE_HZ as usize;
    let tail_samples = TARGET_SAMPLE_RATE_HZ as usize / 2; // 0.5 s final flush chunk
    let main_body = vec![1_200_i16; total_samples - tail_samples];
    let final_chunk = vec![1_200_i16; tail_samples];

    let mut total_ms = Vec::with_capacity(iterations);
    let mut journal_ms = Vec::with_capacity(iterations);
    let mut wav_ms = Vec::with_capacity(iterations);
    let mut convert_ms = Vec::with_capacity(iterations);

    for idx in 0..iterations {
        let wav_path = tmp.path().join(format!("stop_30s_{idx}.wav"));
        let mut journal = RecordingJournal::start(JournalConfig::for_output_file(&wav_path), None)
            .map_err(|e| format!("journal start: {e}"))?;
        // Pre-write the first 29.5 s of audio (simulating live capture prior to Stop).
        for chunk in main_body.chunks(16_000) {
            if !journal.append_i16(chunk) {
                return Err("journal append body failed".to_owned());
            }
        }

        // Timed Stop phase:
        let t_total = Instant::now();

        // Phase A: Journal's final chunk write & finish flush
        let t_journal = Instant::now();
        if !journal.append_i16(&final_chunk) {
            return Err("journal append final chunk failed".to_owned());
        }
        if !journal.finish(None) {
            return Err("journal finish timed out".to_owned());
        }
        let j_ms = t_journal.elapsed().as_secs_f64() * 1000.0;

        // Phase B: WAV save (export 30 s WAV from journal)
        let t_wav = Instant::now();
        let exported = journal
            .export_wav(&wav_path, 0, None)
            .map_err(|e| format!("journal export_wav: {e}"))?;
        if exported == 0 {
            return Err("journal export_wav wrote 0 bytes".to_owned());
        }
        let w_ms = t_wav.elapsed().as_secs_f64() * 1000.0;

        // Phase C: Conversion to 16 kHz f32 windows for speech inference
        let t_conv = Instant::now();
        let pcm_16k = read_wav_as_16k_mono_f32(&wav_path)
            .map_err(|e| format!("read_wav_as_16k_mono_f32: {e}"))?;
        if pcm_16k.len() != total_samples {
            return Err(format!(
                "expected {total_samples} converted samples, got {}",
                pcm_16k.len()
            ));
        }
        let c_ms = t_conv.elapsed().as_secs_f64() * 1000.0;

        let tot_ms = t_total.elapsed().as_secs_f64() * 1000.0;

        total_ms.push(tot_ms);
        journal_ms.push(j_ms);
        wav_ms.push(w_ms);
        convert_ms.push(c_ms);

        let _ = journal.discard();
        let _ = fs::remove_file(&wav_path);
    }

    Ok(DictationStopSamples {
        total_ms,
        journal_ms,
        wav_ms,
        convert_ms,
    })
}

// ---------------------------------------------------------------------------
// 4. Loopback HTTP multipart upload (ReqwestCloudTransport)
// ---------------------------------------------------------------------------

fn bench_api_upload(iterations: usize) -> Result<(Vec<f64>, Vec<f64>), String> {
    // 1 warmup + `iterations` warm + `iterations` cold requests
    let total_requests = 1 + iterations * 2;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind loopback: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?;

    let server = thread::spawn(move || {
        for _ in 0..total_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers_str = String::from_utf8_lossy(&raw[..pos]);
                    for line in headers_str.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(hend) = header_end
                    && raw.len() >= hend + content_len
                {
                    break;
                }
            }
            let body = r#"{"text":"Fast loopback upload."}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let cfg = CloudEndpointConfig {
        name: "Loopback Benchmark".to_owned(),
        base_url: format!("http://{addr}/v1"),
        api_key: Some("sk-bench".to_owned()),
        model: "gpt-transcribe".to_owned(),
        timeout_s: 5.0,
        response_format: CloudResponseFormat::Json,
        auto_language: None,
        clean_transcript: true,
    };

    // 2 s of 16 kHz PCM (~64 KB WAV upload)
    let pcm = vec![0.05_f32; 2 * TARGET_SAMPLE_RATE as usize];

    let warm_transport = ReqwestCloudTransport::new().map_err(|e| e.to_string())?;
    let warm_backend = OpenAiCompatibleBackend::new(warm_transport, cfg.clone());
    // 1 warmup upload
    warm_backend
        .transcribe(&pcm, &TranscribeOptions::default(), None)
        .map_err(|e| format!("warmup cloud upload: {e}"))?;

    let mut warm_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let res = warm_backend
            .transcribe(&pcm, &TranscribeOptions::default(), None)
            .map_err(|e| format!("warm cloud upload: {e}"))?;
        warm_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        if res.text != "Fast loopback upload." {
            return Err(format!("unexpected cloud upload text: {}", res.text));
        }
    }

    let mut cold_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let cold_transport = ReqwestCloudTransport::new().map_err(|e| e.to_string())?;
        let cold_backend = OpenAiCompatibleBackend::new(cold_transport, cfg.clone());
        let res = cold_backend
            .transcribe(&pcm, &TranscribeOptions::default(), None)
            .map_err(|e| format!("cold cloud upload: {e}"))?;
        cold_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        if res.text != "Fast loopback upload." {
            return Err(format!("unexpected cold upload text: {}", res.text));
        }
    }

    let _ = server.join();
    Ok((warm_ms, cold_ms))
}

// ---------------------------------------------------------------------------
// 5. Loopback TLS remote transcription (ow-remote)
// ---------------------------------------------------------------------------

async fn bench_remote_loopback_tls(iterations: usize) -> Result<(Vec<f64>, Vec<f64>), String> {
    let backend = Arc::new(FakeSpeechBackend::new());
    backend
        .load_model(ModelLoadConfig {
            model_key: "parakeet-v3".into(),
            model_label: "Parakeet TDT 0.6B v3".into(),
            ..ModelLoadConfig::default()
        })
        .map_err(|e| format!("remote fake load: {e}"))?;
    backend.set_responder(|samples: &[f32], opts: &TranscribeOptions| {
        let lang = opts.language.as_deref().unwrap_or("auto");
        let full = format!("bench ({lang}, {} samples)", samples.len());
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

    let identity = HostIdentity::generate("OpenWhisper", "PerfHost").map_err(|e| e.to_string())?;
    let mut cfg = RemoteHostConfig::new(
        "127.0.0.1:0".parse().map_err(|e| format!("addr: {e}"))?,
        "PerfHost",
        identity,
    );
    cfg.addresses = vec!["127.0.0.1".into()];
    let host = RemoteHostServer::start(cfg, backend)
        .await
        .map_err(|e| format!("start remote host: {e}"))?;

    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let client = RemoteClient::default();
    let paired = client
        .pair_with_code("127.0.0.1", host.port(), "24-68 10", "Perf Client")
        .await
        .map_err(|e| format!("pair remote client: {e}"))?;
    let token = paired.token.clone();
    let pairing = paired.into_client_pairing("127.0.0.1", host.port());

    let conn = RemoteConnection::connect(&pairing, &token, RemoteConnectOptions::default())
        .await
        .map_err(|e| format!("connect remote tls: {e}"))?;

    // 10 s of deterministic 16 kHz mono audio (160,000 samples -> 320 KB PCM16 LE).
    let samples_10s: Vec<f32> = (0..160_000)
        .map(|i| ((i as f32 * 0.05).sin()) * 0.25)
        .collect();

    // Warmup both paths.
    let _ = conn
        .request("describe", json!({}), &[], Some(Duration::from_secs(5)))
        .await
        .map_err(|e| format!("warmup describe: {e}"))?;
    let _ = conn
        .transcribe(&samples_10s, Some("en"), &[], Some(Duration::from_secs(10)))
        .await
        .map_err(|e| format!("warmup transcribe: {e}"))?;

    let mut request_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let desc = conn
            .request("describe", json!({}), &[], Some(Duration::from_secs(5)))
            .await
            .map_err(|e| format!("remote describe: {e}"))?;
        if desc.get("available") != Some(&Value::Bool(true)) {
            return Err(format!("unexpected remote describe reply: {desc}"));
        }
        request_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    let mut round_trip_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        let reply = conn
            .transcribe(&samples_10s, Some("en"), &[], Some(Duration::from_secs(10)))
            .await
            .map_err(|e| format!("remote transcribe: {e}"))?;
        if !reply["text"]
            .as_str()
            .unwrap_or("")
            .contains("160000 samples")
        {
            return Err(format!("unexpected remote transcribe reply: {reply}"));
        }
        round_trip_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    conn.close();
    host.stop().await;
    Ok((round_trip_ms, request_ms))
}

// ---------------------------------------------------------------------------
// 6. NativeAgentCore + loopback SSE (ow-meeting / ow-ai)
// ---------------------------------------------------------------------------

async fn bench_agent_loopback_sse(iterations: usize) -> Result<(Vec<f64>, Vec<f64>), String> {
    let turn_counter = Arc::new(AtomicUsize::new(0));
    let turn_counter_srv = Arc::clone(&turn_counter);

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let ctr = Arc::clone(&turn_counter_srv);
            async move {
                let n = ctr.fetch_add(1, Ordering::AcqRel);
                let sse_body = if n.is_multiple_of(2) {
                    concat!(
                        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"patch_state\",\"arguments\":\"{\\\"ops\\\":[{\\\"op\\\":\\\"set_topic\\\",\\\"text\\\":\\\"Perf\\\",\\\"evidence\\\":[\\\"sg_1\\\"]}]}\"}}]},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12,\"total_tokens\":52}}\n\n",
                        "data: [DONE]\n\n"
                    )
                } else {
                    concat!(
                        "data: {\"id\":\"cmpl_2\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Done.\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"cmpl_2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":4,\"total_tokens\":64}}\n\n",
                        "data: [DONE]\n\n"
                    )
                };
                (
                    [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
                    sse_body,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("bind loopback sse: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("sse addr: {e}"))?;
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut profile =
        builtin_profile("openai").ok_or_else(|| "missing builtin openai profile".to_owned())?;
    profile.base_url = Some(format!("http://{addr}/v1"));

    let client: Arc<dyn TextLlmClient> =
        Arc::new(ReqwestLlmClient::new().map_err(|e| format!("reqwest llm client: {e}"))?);
    let core = NativeAgentCore::new(
        client,
        NativeAgentConfig {
            profile,
            api_key: "sk-loopback-perf".to_owned(),
            // The synthetic server above implements Chat Completions SSE.
            // GPT-4o and newer models use the Responses protocol.
            model: "gpt-4".to_owned(),
            reasoning_level: None,
            budgets: PassBudgets::default(),
        },
    );
    core.initialize()
        .await
        .map_err(|e| format!("init native agent core: {e}"))?;

    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_perf_sse", "SSE Perf"),
        None,
    ));
    store
        .append_segments(vec![StoredSegment {
            id: "sg_1".to_owned(),
            seq: 1,
            start_s: 0.0,
            end_s: 1.0,
            text: "Perf check.".to_owned(),
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        }])
        .map_err(|e| e.to_string())?;

    let mut ttft_ms = Vec::with_capacity(iterations);
    let mut pass_ms = Vec::with_capacity(iterations);

    // 1 warmup pass + `iterations` measured passes
    for iter in 0..(iterations + 1) {
        let start = Instant::now();
        let first_tick = Arc::new(Mutex::new(None::<f64>));
        let first_tick_cb = Arc::clone(&first_tick);
        let on_activity = Arc::new(move |_tick| {
            let mut guard = first_tick_cb.lock().expect("ttft tick lock");
            if guard.is_none() {
                *guard = Some(start.elapsed().as_secs_f64() * 1000.0);
            }
        });

        let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "perf_agent",
            Arc::new(DisabledReadSources),
        ));
        let res = core
            .run_pass(
                CheckpointPayload {
                    request_id: format!("perf_{iter}"),
                    state_snapshot: store.snapshot(),
                    recent_segments: Vec::new(),
                    new_segments: store.segments(),
                    is_polish: false,
                    is_consolidation: false,
                    is_note_taker: false,
                    note_adjustment: None,
                    report_views: Vec::new(),
                },
                host,
                Some(on_activity),
            )
            .await;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        if !res.ok {
            server_task.abort();
            return Err(format!("agent SSE pass failed: {:?}", res.error));
        }

        if iter >= 1 {
            let ttft = first_tick
                .lock()
                .expect("ttft read lock")
                .unwrap_or(elapsed);
            ttft_ms.push(ttft);
            pass_ms.push(elapsed);
        }
    }

    server_task.abort();
    Ok((ttft_ms, pass_ms))
}

// ---------------------------------------------------------------------------
// 7. ShutdownPlan cancellation timings
// ---------------------------------------------------------------------------

struct ShutdownSamples {
    quit_tx_ms: Vec<f64>,
    quit_inst_ms: Vec<f64>,
    shutdown_secs: Vec<f64>,
}

fn bench_shutdown_plan(iterations: usize) -> Result<ShutdownSamples, String> {
    let mut quit_tx_ms = Vec::with_capacity(iterations);
    let mut quit_inst_ms = Vec::with_capacity(iterations);
    let mut shutdown_secs = Vec::with_capacity(iterations);

    for i in 0..iterations {
        // Scenario A: Quit while SpeechScheduler has an active dictation job
        let speech = Arc::new(FakeSpeechBackend::ready());
        speech.set_latency(Duration::from_millis(60));
        let scheduler = SpeechScheduler::new(Arc::clone(&speech) as Arc<dyn SpeechBackend>);
        let lease = scheduler
            .try_acquire_lease(
                SpeechLane::Dictation,
                format!("quit-tx-{i}"),
                ClaimGates::default(),
            )
            .map_err(|e| format!("quit lease: {e}"))?;
        let job = scheduler.submit(SpeechJob {
            lane: SpeechLane::Dictation,
            pcm_16k: vec![0.1_f32; 4_000],
            options: TranscribeOptions {
                cancel: lease.cancel_token(),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });

        let mut plan = ShutdownPlan::new();
        plan.add(ShutdownStep::CancelRoot, "cancel_dictation", "cancel");
        plan.add(
            ShutdownStep::InterruptBackends,
            "drain_speech_job",
            "speech",
        );
        plan.add(ShutdownStep::Persistence, "flush_state", "persistence");
        plan.add(ShutdownStep::Database, "close_db", "db");

        let mut job_opt = Some(job);
        let mut lease_opt = Some(lease);
        let t0 = Instant::now();
        let report = plan.execute_with(|task| match task.name.as_str() {
            "cancel_dictation" => {
                if let Some(ref l) = lease_opt {
                    l.cancel();
                }
                if let Some(ref j) = job_opt {
                    j.cancel();
                }
                Ok(())
            }
            "drain_speech_job" => {
                if let Some(j) = job_opt.take() {
                    let _ = j.wait();
                }
                if let Some(l) = lease_opt.take() {
                    l.release();
                }
                Ok(())
            }
            _ => Ok(()),
        });
        let tx_elapsed = t0.elapsed();
        if report.aborted_error.is_some() {
            return Err(format!(
                "quit_transcribing aborted: {:?}",
                report.aborted_error
            ));
        }
        quit_tx_ms.push(tx_elapsed.as_secs_f64() * 1000.0);
        shutdown_secs.push(tx_elapsed.as_secs_f64());

        // Scenario B: Quit while an installer/download worker is streaming chunks
        let cancel_token = CancelToken::new();
        let worker_cancel = cancel_token.clone();
        let worker = thread::spawn(move || {
            for _ in 0..200 {
                if worker_cancel.is_canceled() {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
        });

        let mut install_plan = ShutdownPlan::new();
        install_plan.add(ShutdownStep::CancelRoot, "cancel_install", "install");
        install_plan.add(ShutdownStep::Backends, "join_install_worker", "worker");
        install_plan.add(ShutdownStep::Database, "close_db", "db");

        let mut worker_opt = Some(worker);
        let t1 = Instant::now();
        let report2 = install_plan.execute_with(|task| match task.name.as_str() {
            "cancel_install" => {
                cancel_token.cancel();
                Ok(())
            }
            "join_install_worker" => {
                if let Some(handle) = worker_opt.take() {
                    let _ = handle.join();
                }
                Ok(())
            }
            _ => Ok(()),
        });
        let inst_elapsed = t1.elapsed();
        if report2.aborted_error.is_some() {
            return Err(format!(
                "quit_installing aborted: {:?}",
                report2.aborted_error
            ));
        }
        quit_inst_ms.push(inst_elapsed.as_secs_f64() * 1000.0);
        shutdown_secs.push(inst_elapsed.as_secs_f64());
    }

    Ok(ShutdownSamples {
        quit_tx_ms,
        quit_inst_ms,
        shutdown_secs,
    })
}
