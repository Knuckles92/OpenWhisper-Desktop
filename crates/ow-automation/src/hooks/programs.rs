//! Program hooks with sanitized `OPENWHISPER_*` child environments behind an injectable
//! `ProgramLauncher` trait (`services/automation/programs.py`).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

use crate::hooks::event_bus::{BusEvent, EVENT_SCHEMA_VERSION, new_event_id, now_iso_ms};
use crate::hooks::models::ProgramHookConfig;
use crate::hooks::webhooks::BoxFuture;

/// Maximum stdout retained from a program hook or action (1 MiB).
pub const MAX_STDOUT_BYTES: usize = 1024 * 1024;

/// Maximum run history records kept per program hook in memory.
pub const MAX_PROGRAM_RECORDS: usize = 20;

/// Synthetic event type sent by "Run test".
pub const PROGRAM_TEST_EVENT_TYPE: &str = "program.test";

/// Sensitive environment variable names stripped from child environments.
const STRIPPED_ENV_KEYS: &[&str] = &[
    "OPENWHISPER_API_TOKEN",
    "OPENWHISPER_TOKEN",
    "OPENWHISPER_MCP_TOKEN",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "TYPESAFE_API_KEY",
    "HF_TOKEN",
    "HUGGINGFACE_HUB_TOKEN",
];

/// Sanitize a child process environment by removing OpenWhisper secrets and API keys,
/// then layering explicit `OPENWHISPER_*` hook/action variables on top.
#[must_use]
pub fn sanitize_child_env(
    base_env: &BTreeMap<String, String>,
    extra: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in base_env {
        if is_sensitive_env_key(k) {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    for (k, v) in extra {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// Build a sanitized environment from the current process environment plus `extra`.
#[must_use]
pub fn process_child_env(extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let base: BTreeMap<String, String> = std::env::vars().collect();
    sanitize_child_env(&base, extra)
}

#[must_use]
pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if STRIPPED_ENV_KEYS.contains(&upper.as_str()) {
        return true;
    }
    if upper.starts_with("OPENWHISPER_")
        && (upper.contains("SECRET") || upper.contains("TOKEN") || upper.contains("API_KEY"))
    {
        return true;
    }
    if upper.starts_with("FIORIVOCE_")
        && (upper.contains("SECRET") || upper.contains("TOKEN") || upper.contains("API_KEY"))
    {
        return true;
    }
    false
}

/// Specification of one child program invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramSpec {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub timeout: Duration,
}

/// Output captured from a single [`ProgramLauncher::run`] invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramOutput {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

/// Object-safe subprocess launcher trait for program hooks, program filters, and program actions.
pub trait ProgramLauncher: Send + Sync {
    fn run(&self, spec: ProgramSpec) -> BoxFuture<'_, ProgramOutput>;
}

/// Pump both pipes while the action's parent is running. Once it exits,
/// helpers that inherited either end get at most one more second of I/O.
pub async fn capture_program(
    wait: impl Future<Output = Result<i32, String>>,
    mut stdin: impl tokio::io::AsyncWrite + Unpin,
    mut stdout: impl tokio::io::AsyncRead + Unpin,
    input: &[u8],
    timeout: Duration,
) -> Result<(i32, Vec<u8>), String> {
    let mut output = Vec::new();
    let timeout = timeout.max(Duration::from_millis(50));
    let code = {
        let write = async move {
            let _ = stdin.write_all(input).await;
            let _ = stdin.shutdown().await;
        };
        let read = async {
            let _ = (&mut stdout)
                .take(MAX_STDOUT_BYTES as u64)
                .read_to_end(&mut output)
                .await;
            // Drain the excess so a verbose program can finish.
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        };
        let pipes = async { tokio::join!(write, read) };
        tokio::pin!(pipes);
        let wait = tokio::time::timeout(timeout, wait);
        tokio::pin!(wait);
        let (result, draining) = tokio::select! {
            result = &mut wait => (result, true),
            _ = &mut pipes => (wait.await, false),
        };
        let code = result.map_err(|_| format!("Timed out after {} s", timeout.as_secs_f64()))??;
        if draining {
            let _ = tokio::time::timeout(Duration::from_secs(1), pipes).await;
        }
        code
    };
    Ok((code, output))
}

#[cfg(test)]
#[tokio::test]
async fn inherited_pipes_cannot_hold_the_action_open_after_parent_exit() {
    let (mut helper, output) = tokio::io::duplex(16);
    helper.write_all(b"result").await.unwrap();
    let (input, _unread) = tokio::io::duplex(1);
    let (code, bytes) = tokio::time::timeout(
        Duration::from_secs(3),
        capture_program(
            std::future::ready(Ok(0)),
            input,
            output,
            b"unread input",
            Duration::from_secs(60),
        ),
    )
    .await
    .expect("bounded post-exit drain")
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(bytes, b"result");
    assert!(helper.write_all(b"too late").await.is_err());
}

/// Production [`ProgramLauncher`] using `tokio::process::Command` without a shell.
#[derive(Debug, Default, Clone, Copy)]
pub struct TokioProgramLauncher;

impl ProgramLauncher for TokioProgramLauncher {
    fn run(&self, spec: ProgramSpec) -> BoxFuture<'_, ProgramOutput> {
        Box::pin(async move {
            let started = Instant::now();
            if spec.program.trim().is_empty() {
                return ProgramOutput {
                    exit_code: None,
                    stdout: Vec::new(),
                    elapsed_ms: 0,
                    error: Some("Choose the program to run.".to_owned()),
                };
            }
            let mut cmd = Command::new(&spec.program);
            // Headless callers and standalone tests can also run plugins.
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            cmd.args(&spec.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .env_clear()
                .envs(&spec.env)
                .kill_on_drop(true);
            if let Some(ref cwd) = spec.cwd
                && !cwd.is_empty()
            {
                cmd.current_dir(cwd);
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    let msg = match err.kind() {
                        std::io::ErrorKind::NotFound => "The program wasn't found.".to_owned(),
                        std::io::ErrorKind::PermissionDenied => {
                            "The program isn't allowed to run (permission denied).".to_owned()
                        }
                        _ => format!("The program couldn't start ({:?}).", err.kind()),
                    };
                    return ProgramOutput {
                        exit_code: None,
                        stdout: Vec::new(),
                        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                        error: Some(msg),
                    };
                }
            };

            let stdin_data = spec.stdin;
            let mut stdin_pipe = child.stdin.take();
            let mut stdout_pipe = child.stdout.take();

            let io_fut = async move {
                let write_fut = async {
                    if let Some(mut pipe) = stdin_pipe.take() {
                        let _ = pipe.write_all(&stdin_data).await;
                        let _ = pipe.shutdown().await;
                    }
                };
                let read_fut = async {
                    let mut buf = Vec::new();
                    if let Some(pipe) = stdout_pipe.take() {
                        let mut limited = pipe.take((MAX_STDOUT_BYTES + 1) as u64);
                        let _ = limited.read_to_end(&mut buf).await;
                        if buf.len() > MAX_STDOUT_BYTES {
                            buf.truncate(MAX_STDOUT_BYTES);
                        }
                    }
                    buf
                };
                let (_, stdout) = tokio::join!(write_fut, read_fut);
                let status = child.wait().await;
                (status, stdout)
            };

            match tokio::time::timeout(spec.timeout.max(Duration::from_millis(50)), io_fut).await {
                Ok((Ok(status), stdout)) => ProgramOutput {
                    exit_code: status.code(),
                    stdout,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                    error: None,
                },
                Ok((Err(err), stdout)) => ProgramOutput {
                    exit_code: None,
                    stdout,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                    error: Some(format!("The program couldn't run ({:?}).", err.kind())),
                },
                Err(_) => {
                    let secs = (spec.timeout.as_secs_f64() * 1000.0).round() / 1000.0;
                    ProgramOutput {
                        exit_code: None,
                        stdout: Vec::new(),
                        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                        error: Some(format!("Timed out after {secs} s")),
                    }
                }
            }
        })
    }
}

type ProgramHandler = Arc<dyn Fn(&ProgramSpec) -> ProgramOutput + Send + Sync>;

/// Fake [`ProgramLauncher`] for deterministic unit testing without spawning real OS processes.
#[derive(Clone, Default)]
pub struct FakeProgramLauncher {
    specs: Arc<Mutex<Vec<ProgramSpec>>>,
    outputs: Arc<Mutex<VecDeque<ProgramOutput>>>,
    handler: Arc<Mutex<Option<ProgramHandler>>>,
}

impl std::fmt::Debug for FakeProgramLauncher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeProgramLauncher")
            .field("recorded_runs", &self.specs.lock().map(|s| s.len()).ok())
            .finish()
    }
}

impl FakeProgramLauncher {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a scripted output for the next invocation.
    pub fn push_output(&self, output: ProgramOutput) {
        self.outputs
            .lock()
            .expect("fake outputs lock")
            .push_back(output);
    }

    /// Install a dynamic handler callback.
    pub fn set_handler<F>(&self, handler: F)
    where
        F: Fn(&ProgramSpec) -> ProgramOutput + Send + Sync + 'static,
    {
        *self.handler.lock().expect("fake handler lock") = Some(Arc::new(handler));
    }

    /// Return all captured [`ProgramSpec`] invocations.
    #[must_use]
    pub fn captured_specs(&self) -> Vec<ProgramSpec> {
        self.specs.lock().expect("fake specs lock").clone()
    }
}

impl ProgramLauncher for FakeProgramLauncher {
    fn run(&self, spec: ProgramSpec) -> BoxFuture<'_, ProgramOutput> {
        self.specs
            .lock()
            .expect("fake specs lock")
            .push(spec.clone());
        let queued = self.outputs.lock().expect("fake outputs lock").pop_front();
        let out = if let Some(o) = queued {
            o
        } else if let Some(cb) = self.handler.lock().expect("fake handler lock").clone() {
            cb(&spec)
        } else {
            ProgramOutput {
                exit_code: Some(0),
                stdout: Vec::new(),
                elapsed_ms: 1,
                error: None,
            }
        };
        Box::pin(async move { out })
    }
}

/// Record of one program hook execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub event_id: String,
    pub at: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub error: String,
}

/// Program hook runner building sanitized `OPENWHISPER_EVENT_*` environments and tracking history.
pub struct ProgramHookEngine {
    launcher: Arc<dyn ProgramLauncher>,
    base_env: Option<BTreeMap<String, String>>,
    records: Mutex<HashMap<String, VecDeque<RunRecord>>>,
}

impl ProgramHookEngine {
    #[must_use]
    pub fn new(launcher: Arc<dyn ProgramLauncher>) -> Self {
        Self {
            launcher,
            base_env: None,
            records: Mutex::new(HashMap::new()),
        }
    }

    /// Provide a deterministic base environment (ideal for testing env sanitization).
    #[must_use]
    pub fn with_base_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.base_env = Some(env);
        self
    }

    /// Run `program` once for `event`, writing wire JSON + `\n` to stdin and setting
    /// `OPENWHISPER_EVENT_TYPE`, `OPENWHISPER_EVENT_ID`, and `OPENWHISPER_EVENT_SEQ`.
    pub async fn run_event(&self, program: &ProgramHookConfig, event: &BusEvent) -> RunRecord {
        let at = now_iso_ms();
        let mut extra = BTreeMap::new();
        extra.insert(
            "OPENWHISPER_EVENT_TYPE".to_owned(),
            event.event_type.clone(),
        );
        extra.insert("OPENWHISPER_EVENT_ID".to_owned(), event.id.clone());
        extra.insert("OPENWHISPER_EVENT_SEQ".to_owned(), event.seq.to_string());

        let env = match &self.base_env {
            Some(base) => sanitize_child_env(base, &extra),
            None => process_child_env(&extra),
        };

        let mut stdin = event.to_wire_json().unwrap_or_else(|_| "{}".to_owned());
        stdin.push('\n');

        let spec = ProgramSpec {
            program: program.program.clone(),
            args: program.args.clone(),
            stdin: stdin.into_bytes(),
            env,
            cwd: None,
            timeout: Duration::from_secs(u64::from(program.timeout_s.max(1))),
        };

        let output = self.launcher.run(spec).await;
        let error = if let Some(err) = output.error {
            err
        } else if output.exit_code != Some(0) {
            format!("Exited with code {}", output.exit_code.unwrap_or(-1))
        } else {
            String::new()
        };

        let record = RunRecord {
            event_id: event.id.clone(),
            at,
            ok: error.is_empty(),
            exit_code: output.exit_code,
            elapsed_ms: output.elapsed_ms,
            error,
        };
        self.remember(&program.id, record.clone());
        record
    }

    /// Run a synthetic `program.test` event against `program`.
    pub async fn run_test(&self, program: &ProgramHookConfig) -> RunRecord {
        let synthetic = BusEvent {
            id: new_event_id(),
            seq: 0,
            event_type: PROGRAM_TEST_EVENT_TYPE.to_owned(),
            time: now_iso_ms(),
            v: EVENT_SCHEMA_VERSION,
            data: json!({
                "message": "This is a test run from RustyWhisper.",
                "program_id": program.id,
            }),
            app_event: None,
            entry_ids: Vec::new(),
        };
        self.run_event(program, &synthetic).await
    }

    /// Recent execution records for `program_id`, newest first.
    #[must_use]
    pub fn runs(&self, program_id: &str) -> Vec<RunRecord> {
        self.records
            .lock()
            .expect("program records lock")
            .get(program_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn remember(&self, program_id: &str, record: RunRecord) {
        let mut guard = self.records.lock().expect("program records lock");
        let queue = guard
            .entry(program_id.to_owned())
            .or_insert_with(|| VecDeque::with_capacity(MAX_PROGRAM_RECORDS));
        if queue.len() >= MAX_PROGRAM_RECORDS {
            queue.pop_back();
        }
        queue.push_front(record);
    }
}
