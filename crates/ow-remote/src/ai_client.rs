//! Asking the paired host to do AI work for this computer.
//!
//! Wire-compatible with `services/remote_asr/ai_client.py`. These requests use connections of
//! their own, so a slow answer never holds up dictation. Dropping a request closes its
//! connection. Quick answers also send an explicit cancellation by question ID.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::runtime::Runtime;

use crate::RemoteError;
use crate::ai_host::{ActivitySink, AiService, MAX_AI_JSON_BYTES, SHOT_CHUNK_BYTES, not_shared};
use crate::client::{RemoteConnectOptions, RemoteConnection};
use crate::pairing::ClientPairing;
use crate::wire::hex_encode_lower;

const MAX_IDLE: usize = 4;
/// Idle connections older than this are dropped before a router does it.
const IDLE_FOR: Duration = Duration::from_secs(115);
const WRITE_UP_TIMEOUT: Duration = Duration::from_secs(360);
const POLL_EVERY: Duration = Duration::from_millis(500);

/// The saved pairing and its token, or `None` when no host is paired.
pub type PairingSource = Arc<dyn Fn() -> Option<(ClientPairing, String)> + Send + Sync>;

struct Idle {
    pairing: ClientPairing,
    token: String,
    conn: RemoteConnection,
    since: Instant,
}

/// What a request carries besides its fields.
enum Body {
    Json(Value),
    /// Arm the cancellation guard only once the question can be sent.
    Ask(Value, Box<Running>),
    /// Keep receiving a stage reply once sent, but never start a new upload
    /// if its caller left while the connection was being established.
    Stage(Value, std::sync::Weak<()>),
    Bytes(Vec<u8>),
}

struct Inner {
    pairing: PairingSource,
    approved: Option<ClientPairing>,
    options: RemoteConnectOptions,
    idle: Mutex<Vec<Idle>>,
}

#[derive(Default)]
struct ConnectionRuntime {
    thread: OnceLock<Runtime>,
}

/// Connections to the paired host for AI work.
#[derive(Clone)]
pub struct RemoteAi {
    inner: Arc<Inner>,
    /// Connections outlive the request that opened them, so they run here and not on the
    /// caller's runtime, which may be gone by the next request.
    runtime: Arc<ConnectionRuntime>,
}

/// A walkthrough for the host to write up.
#[derive(Debug, Clone, Default)]
pub struct RemoteWriteUp {
    pub markdown: String,
    pub instructions: String,
    pub follow_notes: bool,
    pub duration_s: f64,
    pub shots: Vec<PathBuf>,
    pub notes: Vec<(String, usize)>,
}

impl RemoteAi {
    #[must_use]
    pub fn new(pairing: PairingSource) -> Self {
        Self::with_options(pairing, RemoteConnectOptions::default())
    }

    #[must_use]
    pub fn with_options(pairing: PairingSource, options: RemoteConnectOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                pairing,
                approved: None,
                options,
                idle: Mutex::default(),
            }),
            runtime: Arc::default(),
        }
    }

    /// Bind requests to the approved pairing.
    /// Resolve credentials and current addresses afresh, without retaining the original token.
    #[must_use]
    pub fn for_pairing(&self, approved: ClientPairing) -> Self {
        Self {
            inner: Arc::new(Inner {
                pairing: self.inner.pairing.clone(),
                approved: Some(approved),
                options: self.inner.options.clone(),
                idle: Mutex::default(),
            }),
            runtime: self.runtime.clone(),
        }
    }

    /// Whether a host is paired. Says nothing about whether it answers.
    #[must_use]
    pub fn paired(&self) -> bool {
        self.inner.paired().is_ok()
    }

    /// The current destination for a consent decision, without its credential.
    pub fn current_pairing(&self) -> Result<ClientPairing, RemoteError> {
        self.inner.paired().map(|(pairing, _)| pairing)
    }

    /// The paired host's name.
    #[must_use]
    pub fn host_name(&self) -> String {
        self.inner
            .paired()
            .map_or_else(|_| String::new(), |(p, _)| p.host_name)
    }

    /// What the host says it does now (`ready.capabilities`).
    pub async fn capabilities(&self) -> Result<Value, RemoteError> {
        Ok(self.ready().await?["capabilities"].take())
    }

    /// The host's greeting: its name, what it shares, and what answers for each service.
    pub async fn ready(&self) -> Result<Value, RemoteError> {
        let inner = Arc::clone(&self.inner);
        let mut task = StopOnDrop(self.runtime()?.spawn(async move {
            let (pairing, token) = inner.paired()?;
            // A kept connection remembers what was shared when it opened, so ask anew.
            let conn = inner
                .connect(&pairing, &token, Duration::from_secs(6))
                .await?;
            let ready = conn.ready().clone();
            inner.keep(pairing, token, conn);
            Ok(ready)
        }));
        (&mut task.0)
            .await
            .unwrap_or_else(|err| Err(RemoteError::Protocol(err.to_string())))
    }

    /// The host's statistics, as it chooses to show them.
    pub async fn stats(&self) -> Result<Value, RemoteError> {
        let inner = Arc::clone(&self.inner);
        let mut task = StopOnDrop(self.runtime()?.spawn(async move {
            let (pairing, token) = inner.paired()?;
            let conn = inner
                .connect(&pairing, &token, Duration::from_secs(6))
                .await?;
            let summary = conn
                .request("host_stats", json!({}), &[], Some(Duration::from_secs(20)))
                .await?;
            inner.keep(pairing, token, conn);
            Ok(summary)
        }));
        (&mut task.0)
            .await
            .unwrap_or_else(|err| Err(RemoteError::Protocol(err.to_string())))
    }

    /// Clean up or rewrite `text`. Returns `{text, provider, model}`.
    pub async fn text(
        &self,
        text: &str,
        system_prompt: &str,
        reasoning: Option<&str>,
        deadline: Duration,
    ) -> Result<Value, RemoteError> {
        let mut body = json!({
            "text": text,
            "timeout_s": deadline.as_secs_f64(),
            "deadline_s": deadline.as_secs_f64(),
        });
        if !system_prompt.is_empty() {
            body["system_prompt"] = json!(system_prompt);
        }
        if let Some(reasoning) = reasoning {
            body["reasoning"] = json!(reasoning);
        }
        self.request(
            AiService::TextCleanup,
            "text_cleanup",
            Body::Json(body),
            Map::new(),
            deadline + Duration::from_secs(2),
        )
        .await
    }

    /// Ask typed questions about `state`. Returns `{answers, provider, model}`.
    pub async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        let timeout = timeout.max(Duration::from_millis(500));
        self.request(
            AiService::FastJudgments,
            "fast_judge",
            Body::Json(json!({
                "state": state,
                "questions": questions,
                "timeout_s": timeout.as_secs_f64(),
            })),
            Map::new(),
            timeout + Duration::from_secs(2),
        )
        .await
    }

    /// Ask the host's coding agent. Returns `{ok, output, message, stopped, agent}`.
    pub async fn ask(
        &self,
        agent: &str,
        text: &str,
        model: &str,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        let timeout = timeout.clamp(Duration::from_secs(1), Duration::from_secs(300));
        let id = uuid::Uuid::new_v4().simple().to_string()[..16].to_owned();
        let question = json!({
            "text": text,
            "agent": agent,
            "model": model,
            "timeout_s": timeout.as_secs_f64(),
            "ask_id": id,
        });
        let guard = Running {
            ai: self.clone(),
            cancel_at: None,
            service: AiService::AgentAsk,
            cancel_op: "agent_ask_cancel",
            id,
            finished: true,
        };
        self.request(
            AiService::AgentAsk,
            "agent_ask",
            Body::Ask(question, Box::new(guard)),
            Map::new(),
            timeout + Duration::from_secs(5),
        )
        .await
    }

    /// Have a walkthrough written up. Returns `{markdown, look, agent_name}`.
    pub async fn write_up(&self, job: RemoteWriteUp) -> Result<Value, RemoteError> {
        self.write_up_cancellable(job, std::future::pending()).await
    }

    /// Stop reading, uploading or waiting as soon as the caller cancels.
    /// Cancellation also wins over a result that became ready at the same time.
    pub async fn write_up_cancellable(
        &self,
        job: RemoteWriteUp,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Value, RemoteError> {
        tokio::select! {
            biased;
            () = cancel => Err(crate::ai_host::refused("canceled", "Canceled")),
            result = self.write_up_inner(job) => result,
        }
    }

    async fn write_up_inner(&self, job: RemoteWriteUp) -> Result<Value, RemoteError> {
        let service = AiService::WalkthroughWriteup;
        let ai = self.for_pairing(self.inner.paired()?.0);
        let mut shots = Vec::new();
        let mut about = Vec::new();
        for path in &job.shots {
            let bytes = tokio::fs::read(path).await?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut hash = Sha256::new();
            for chunk in bytes.chunks(SHOT_CHUNK_BYTES) {
                hash.update(chunk);
                tokio::task::yield_now().await;
            }
            about.push(json!({
                "name": name,
                "size": bytes.len(),
                "sha256": hex_encode_lower(&hash.finalize()),
            }));
            shots.push((name, bytes));
        }
        let short = Duration::from_secs(30);
        let owner = Arc::new(());
        let body = Body::Stage(
            json!({
                "markdown": job.markdown,
                "instructions": job.instructions,
                "follow_notes": job.follow_notes,
                "notes": job.notes.iter().map(|(text, section)| json!({"text":text, "section":section})).collect::<Vec<_>>(),
                "duration_s": job.duration_s,
                "shots": about,
                "stage_only": true,
            }),
            Arc::downgrade(&owner),
        );
        // Only the host knows the new job ID. If the caller disappears during
        // staging, finish receiving its reply and drop the guard on this runtime.
        let mut running = self
            .runtime()?
            .spawn(async move {
                let original = ai.inner.paired()?;
                let started = ai
                    .inner
                    .request_at(
                        original.clone(),
                        service,
                        "walkthrough_writeup_start",
                        body,
                        Map::new(),
                        short,
                    )
                    .await?;
                let mut running =
                    Running::new(&ai, service, "walkthrough_writeup_cancel", &started)?;
                running.cancel_at = Some(original);
                Ok::<_, RemoteError>(running)
            })
            .await
            .map_err(|err| RemoteError::Protocol(err.to_string()))??;
        drop(owner);
        for (name, bytes) in &shots {
            let mut offset = 0;
            for chunk in bytes.chunks(SHOT_CHUNK_BYTES) {
                let mut fields = running.fields();
                fields.insert("name".into(), json!(name));
                fields.insert("offset".into(), json!(offset));
                running
                    .ai
                    .request(
                        service,
                        "walkthrough_writeup_put",
                        Body::Bytes(chunk.to_vec()),
                        fields,
                        short,
                    )
                    .await?;
                offset += chunk.len();
            }
        }
        let started = running
            .ai
            .request(
                service,
                "walkthrough_writeup_start",
                Body::Bytes(Vec::new()),
                running.fields(),
                short,
            )
            .await?;
        let done = running
            .wait(
                "walkthrough_writeup_status",
                WRITE_UP_TIMEOUT,
                started,
                None,
            )
            .await?;
        // A result may have arrived while the user canceled or changed hosts.
        running.ai.inner.paired()?;
        tokio::task::yield_now().await;
        Ok(done)
    }

    /// Run a meeting pass (`meeting_agent_turn`) or report (`meeting_custom_report`) and wait
    /// for its result.
    pub async fn meeting(
        &self,
        op: &'static str,
        request: Value,
        timeout: Duration,
        activity: Option<ActivitySink>,
    ) -> Result<Value, RemoteError> {
        let service = AiService::MeetingAi;
        let started = self
            .request(
                service,
                op,
                Body::Json(request),
                Map::new(),
                Duration::from_secs(30),
            )
            .await?;
        let mut running = Running::new(self, service, "meeting_agent_cancel", &started)?;
        let mut done = running
            .wait("meeting_agent_status", timeout, started, activity)
            .await?;
        Ok(done["result"].take())
    }

    /// The voice in 16 kHz `audio` as numbers. Blocks, for callers without a runtime.
    pub fn speaker_embedding(&self, audio: &[f32]) -> Result<Option<Vec<f32>>, RemoteError> {
        let payload = crate::wire::encode_audio(audio);
        let inner = Arc::clone(&self.inner);
        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime()?.spawn(async move {
            let reply = inner
                .request(
                    AiService::MeetingAi,
                    "speaker_embed",
                    Body::Bytes(payload),
                    Map::new(),
                    Duration::from_secs(15),
                )
                .await;
            let _ = tx.send(reply);
        });
        let reply = rx
            .recv()
            .map_err(|_| RemoteError::Timeout("The paired host did not answer.".to_owned()))??;
        Ok(serde_json::from_value(reply["embedding"].clone())?)
    }

    fn runtime(&self) -> Result<&Runtime, RemoteError> {
        if self.runtime.thread.get().is_none() {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("remote-ai")
                .enable_all()
                .build()?;
            if let Err(extra) = self.runtime.thread.set(runtime) {
                extra.shutdown_background();
            }
        }
        self.runtime
            .thread
            .get()
            .ok_or_else(|| RemoteError::Protocol("Could not start a connection.".to_owned()))
    }

    async fn request(
        &self,
        service: AiService,
        op: &'static str,
        body: Body,
        fields: Map<String, Value>,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        let inner = Arc::clone(&self.inner);
        let mut task = StopOnDrop(
            self.runtime()?
                .spawn(async move { inner.request(service, op, body, fields, timeout).await }),
        );
        (&mut task.0)
            .await
            .unwrap_or_else(|err| Err(RemoteError::Protocol(err.to_string())))
    }
}

impl Drop for ConnectionRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.thread.take() {
            runtime.shutdown_background();
        }
    }
}

struct StopOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for StopOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Inner {
    async fn request(
        &self,
        service: AiService,
        op: &str,
        body: Body,
        fields: Map<String, Value>,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        self.request_at(self.paired()?, service, op, body, fields, timeout)
            .await
    }

    async fn request_at(
        &self,
        (pairing, token): (ClientPairing, String),
        service: AiService,
        op: &str,
        body: Body,
        fields: Map<String, Value>,
        timeout: Duration,
    ) -> Result<Value, RemoteError> {
        let encode = |value: Value| -> Result<Vec<u8>, RemoteError> {
            let bytes = serde_json::to_vec(&value)?;
            if bytes.len() > MAX_AI_JSON_BYTES {
                return Err(RemoteError::InvalidInput(
                    "This is too long to send to the paired host.".to_owned(),
                ));
            }
            Ok(bytes)
        };
        let (payload, owner, mut ask) = match body {
            Body::Bytes(bytes) => (bytes, None, None),
            Body::Json(value) => (encode(value)?, None, None),
            Body::Stage(value, owner) => (encode(value)?, Some(owner), None),
            Body::Ask(value, guard) => (encode(value)?, None, Some(guard)),
        };
        let fields = Value::Object(fields);
        let cancel_owned = matches!(op, "walkthrough_writeup_cancel" | "agent_ask_cancel");
        let mut kept = self.take_idle(&pairing, &token);
        loop {
            let reused = kept.is_some();
            let conn = match kept.take() {
                Some(conn) => conn,
                None if cancel_owned => {
                    // The live profile may now belong to a different host.
                    // Reconnect only to the job's saved routes, still pinning
                    // its certificate and authenticating with its own token.
                    let mut options = self.connection_options(timeout);
                    options.routes = None;
                    RemoteConnection::connect(&pairing, &token, options).await?
                }
                None => self.connect(&pairing, &token, timeout).await?,
            };
            if owner
                .as_ref()
                .is_some_and(|caller| caller.upgrade().is_none())
            {
                return Err(crate::ai_host::refused("canceled", "Canceled"));
            }
            if !cancel_owned
                && let Err(err) = check_shared(conn.ready(), service, op, &pairing.host_name)
            {
                // A service may have been enabled since the cached greeting.
                // Retry once on a fresh connection, before sending any payload.
                if reused {
                    continue;
                }
                return Err(err);
            }
            if let Some(guard) = &mut ask {
                // A long connection attempt may span a new pairing. Only the
                // cancellation request can still address a replaced host.
                self.check_question_target(&pairing, &token)?;
                guard.cancel_at = Some((pairing.clone(), token.clone()));
                guard.finished = false;
            }
            let response = conn
                .request(op, fields.clone(), &payload, Some(timeout))
                .await;
            if let Some(guard) = &mut ask {
                if let Ok(reply) = &response {
                    if let Some(id) = reply.get("ask_id")
                        && id.as_str() != Some(guard.id.as_str())
                    {
                        return Err(RemoteError::Protocol(
                            "The paired host answered a different question.".into(),
                        ));
                    }
                    guard.finished = true;
                    self.check_question_target(&pairing, &token)?;
                } else {
                    // Lost replies and timeouts may leave the question running.
                    guard.finished = matches!(
                        &response,
                        Err(RemoteError::Request { .. }
                            | RemoteError::ConnectionLost { sent: false, .. })
                    );
                }
            }
            match response {
                // Only cancellation of this specific job is idempotent if
                // the idle connection closed while delivering its reply.
                Err(RemoteError::ConnectionLost { sent, .. })
                    if reused && (!sent || cancel_owned) => {}
                Err(err @ RemoteError::ConnectionLost { .. }) => return Err(err),
                reply => {
                    if !cancel_owned && conn.alive() {
                        self.keep(pairing, token, conn);
                    }
                    return reply;
                }
            }
        }
    }

    fn check_question_target(
        &self,
        pairing: &ClientPairing,
        token: &str,
    ) -> Result<(), RemoteError> {
        let (current, credential) = self.paired()?;
        if !current.same_pairing(pairing) || credential != token {
            return Err(RemoteError::InvalidInput(
                "The paired computer changed. Ask again on the new host.".into(),
            ));
        }
        Ok(())
    }

    fn paired(&self) -> Result<(ClientPairing, String), RemoteError> {
        let current = (self.pairing)();
        if let Some(approved) = &self.approved
            && current
                .as_ref()
                .is_none_or(|(pairing, _)| !approved.same_pairing(pairing))
        {
            return Err(RemoteError::InvalidInput(
                "The paired computer changed. Approve the new destination before sending more data.".into(),
            ));
        }
        current.ok_or_else(|| {
            RemoteError::InvalidInput("Pair with a RustyWhisper host first.".to_owned())
        })
    }

    fn take_idle(&self, pairing: &ClientPairing, token: &str) -> Option<RemoteConnection> {
        let mut idle = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        idle.retain(|i| {
            i.conn.alive()
                && i.since.elapsed() < IDLE_FOR
                && i.pairing.same_pairing(pairing)
                && i.token == token
        });
        idle.pop().map(|i| i.conn)
    }

    fn keep(&self, pairing: ClientPairing, token: String, conn: RemoteConnection) {
        let mut idle = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if idle.len() >= MAX_IDLE {
            idle.remove(0);
        }
        idle.push(Idle {
            pairing,
            token,
            conn,
            since: Instant::now(),
        });
    }

    async fn connect(
        &self,
        pairing: &ClientPairing,
        token: &str,
        timeout: Duration,
    ) -> Result<RemoteConnection, RemoteError> {
        RemoteConnection::connect(pairing, token, self.connection_options(timeout)).await
    }

    fn connection_options(&self, timeout: Duration) -> RemoteConnectOptions {
        RemoteConnectOptions {
            connect_timeout: timeout.clamp(
                Duration::from_secs(1),
                self.options.connect_timeout.max(Duration::from_secs(1)),
            ),
            ..self.options.clone()
        }
    }
}

/// Say plainly why the host can't do this, before sending it anything.
fn check_shared(
    ready: &Value,
    service: AiService,
    op: &str,
    host: &str,
) -> Result<(), RemoteError> {
    // Notes and speaker embeddings use the same switch on the host but can
    // be offered independently. Never use the other half as authorization.
    let key = if op == "speaker_embed" {
        "speaker_diarization"
    } else {
        service.key()
    };
    match ready["capabilities"][key].as_bool() {
        Some(true) => Ok(()),
        Some(false) if service == AiService::MeetingAi => {
            let task = if op == "speaker_embed" {
                "speaker identification"
            } else {
                "meeting notes"
            };
            Err(crate::ai_host::refused(
                "unavailable",
                format!("{host} isn't offering {task}. Check its Remote engine settings."),
            ))
        }
        Some(false) => Err(not_shared(host, service)),
        None => Err(crate::ai_host::refused(
            "unsupported",
            format!(
                "Update RustyWhisper on {host} to use {} remotely.",
                service.label()
            ),
        )),
    }
}

/// A job running on the host. Dropped before it finishes, it stops the job there.
struct Running {
    ai: RemoteAi,
    /// Only cleanup may still address the original host after a pairing change.
    cancel_at: Option<(ClientPairing, String)>,
    service: AiService,
    cancel_op: &'static str,
    id: String,
    finished: bool,
}

impl Running {
    fn new(
        ai: &RemoteAi,
        service: AiService,
        cancel_op: &'static str,
        started: &Value,
    ) -> Result<Self, RemoteError> {
        let id = started["job_id"].as_str().unwrap_or_default().to_owned();
        if id.is_empty() {
            return Err(RemoteError::Protocol(
                "The paired host did not start the job.".to_owned(),
            ));
        }
        Ok(Self {
            ai: ai.clone(),
            cancel_at: None,
            service,
            cancel_op,
            id,
            finished: false,
        })
    }

    fn fields(&self) -> Map<String, Value> {
        let key = if self.service == AiService::AgentAsk {
            "ask_id"
        } else {
            "job_id"
        };
        Map::from_iter([(key.to_owned(), json!(self.id))])
    }

    async fn wait(
        &mut self,
        status_op: &'static str,
        timeout: Duration,
        mut status: Value,
        activity: Option<ActivitySink>,
    ) -> Result<Value, RemoteError> {
        let give_up = Instant::now() + timeout;
        let mut cursor = 0;
        loop {
            if let Some(show) = &activity {
                for tick in status["activity"].as_array().into_iter().flatten() {
                    show(tick.clone());
                }
            }
            cursor = status["next_activity_cursor"].as_u64().unwrap_or(cursor);
            match status["status"].as_str().unwrap_or_default() {
                "done" | "completed" => {
                    self.finished = true;
                    return Ok(status);
                }
                "failed" => {
                    self.finished = true;
                    let why = status["error"]
                        .as_str()
                        .unwrap_or("The paired host failed.");
                    return Err(crate::ai_host::refused("ai_failed", why));
                }
                "canceled" => {
                    self.finished = true;
                    return Err(crate::ai_host::refused("canceled", "Canceled"));
                }
                _ => {}
            }
            if Instant::now() >= give_up {
                return Err(RemoteError::Timeout(
                    "The paired host took too long.".to_owned(),
                ));
            }
            tokio::time::sleep(POLL_EVERY).await;
            let mut fields = self.fields();
            fields.insert("activity_cursor".into(), json!(cursor));
            status = self
                .ai
                .request(
                    self.service,
                    status_op,
                    Body::Bytes(Vec::new()),
                    fields,
                    Duration::from_secs(30),
                )
                .await?;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let inner = Arc::clone(&self.ai.inner);
        let cancel_at = self.cancel_at.take();
        let (service, op, fields) = (self.service, self.cancel_op, self.fields());
        if let Ok(runtime) = self.ai.runtime() {
            let keep_alive = Arc::clone(&self.ai.runtime);
            runtime.spawn(async move {
                let _keep_alive = keep_alive;
                let Some(target) = cancel_at.or_else(|| inner.paired().ok()) else {
                    return;
                };
                let _ = inner
                    .request_at(
                        target,
                        service,
                        op,
                        Body::Bytes(Vec::new()),
                        fields,
                        Duration::from_secs(5),
                    )
                    .await;
            });
        }
    }
}
