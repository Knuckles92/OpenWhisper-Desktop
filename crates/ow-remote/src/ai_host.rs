//! AI work a host does for its paired computers: text cleanup and rewrites, fast judgments,
//! walkthrough write-ups, quick answers from a coding agent, and meeting notes.
//!
//! Wire-compatible with `services/remote_asr/ai_host.py` and `meeting_host.py`. Each service is
//! off until the host's owner turns it on, and that is read again on every request. Replies carry
//! no keys, addresses or paths, and prompts and answers are never logged. Dropping a request's
//! future stops its work, so a computer that disconnects or cancels leaves nothing running.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::RemoteError;
use crate::pairing::PairedDevice;
use crate::wire::{SAMPLE_RATE, hex_encode_lower, payload_audio};

/// Largest JSON body a request may carry as its payload.
pub const MAX_AI_JSON_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_AI_TEXT_CHARS: usize = 200_000;
pub const MAX_AI_PROMPT_CHARS: usize = 64_000;
/// Largest judgment, its state and questions together.
pub const MAX_JUDGE_CHARS: usize = 24_000;
pub const MAX_ASK_CHARS: usize = 50_000;
const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024;
const MAX_SHOTS: usize = 64;
const MAX_SHOT_BYTES: usize = 10 * 1024 * 1024;
const MAX_SHOTS_TOTAL_BYTES: usize = 50 * 1024 * 1024;
/// Screenshot bytes per `walkthrough_writeup_put`.
pub const SHOT_CHUNK_BYTES: usize = 1024 * 1024;
const MAX_NOTES: usize = 200;
const MAX_NOTE_CHARS: usize = 4_000;
const MAX_SPEAKER_AUDIO_S: usize = 60;
const MAX_ACTIVITY_TICKS: usize = 100;

const MAX_ACTIVE_REQUESTS: usize = 4;
const REQUEST_QUEUE_WAIT: Duration = Duration::from_secs(60);
const MAX_RUNNING_WRITE_UPS: usize = 2;
const MAX_STAGED_WRITE_UPS: usize = 4;
const MAX_MEETING_JOBS_PER_DEVICE: usize = 4;
/// How long a finished answer or an inactive staged upload may be retained.
const JOB_TTL: Duration = Duration::from_secs(15 * 60);

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A service a host can share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiService {
    TextCleanup,
    FastJudgments,
    WalkthroughWriteup,
    AgentAsk,
    MeetingAi,
}

impl AiService {
    pub const ALL: [Self; 5] = [
        Self::TextCleanup,
        Self::FastJudgments,
        Self::WalkthroughWriteup,
        Self::AgentAsk,
        Self::MeetingAi,
    ];

    /// Its name in `ready.capabilities`.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::TextCleanup => "text_cleanup",
            Self::FastJudgments => "fast_judgments",
            Self::WalkthroughWriteup => "walkthrough_writeup",
            Self::AgentAsk => "agent_ask",
            Self::MeetingAi => "meeting_ai",
        }
    }

    /// What people read in "X isn't sharing …".
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::TextCleanup => "AI cleanup and text rewrites",
            Self::FastJudgments => "fast judgments",
            Self::WalkthroughWriteup => "walkthrough AI write-ups",
            Self::AgentAsk => "coding-agent quick answers",
            Self::MeetingAi => "meeting AI or speaker identification",
        }
    }
}

/// Why `host` won't do a service: its owner hasn't turned it on.
#[must_use]
pub fn not_shared(host: &str, service: AiService) -> RemoteError {
    refused(
        "forbidden",
        format!(
            "{host} isn't sharing {}. Turn it on in Settings → Remote engine there.",
            service.label()
        ),
    )
}

/// A refusal with a code the other computer understands.
#[must_use]
pub fn refused(code: &str, message: impl Into<String>) -> RemoteError {
    RemoteError::Request {
        code: Some(code.to_owned()),
        message: message.into(),
        retry_after_ms: None,
    }
}

fn busy(message: &str) -> RemoteError {
    RemoteError::Busy {
        message: message.to_owned(),
        retry_after_ms: 2_000,
    }
}

fn invalid(message: impl Into<String>) -> RemoteError {
    RemoteError::InvalidInput(message.into())
}

/// Whether a service can answer now, and the name to show for what answers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceState {
    pub available: bool,
    pub provider: String,
    pub model: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextJob {
    pub text: String,
    pub system_prompt: String,
    /// How hard the model should think, or `None` for the host's own choice.
    pub reasoning: Option<String>,
    /// Longest one try may take, and all tries together.
    pub timeout: Duration,
    pub deadline: Duration,
}

/// What a model answered, and which one it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer<T> {
    pub value: T,
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AskJob {
    /// The agent asked for, or empty for the host's own choice.
    pub agent: String,
    pub text: String,
    pub model: String,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskAnswer {
    pub ok: bool,
    pub output: String,
    pub message: String,
    pub stopped: bool,
    pub agent: String,
}

/// A walkthrough to write up. Its screenshots are files in `folder`.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteUpJob {
    pub folder: std::path::PathBuf,
    pub markdown: String,
    pub shots: Vec<String>,
    pub instructions: String,
    pub follow_notes: bool,
    /// Notes the user spoke to the writer, and the section each belongs to.
    pub notes: Vec<(String, usize)>,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WriteUpAnswer {
    pub markdown: String,
    pub text_color: String,
    pub heading_color: String,
    pub font: String,
}

/// Receives what a meeting's note taker is doing, for the other computer to show.
pub type ActivitySink = Arc<dyn Fn(Value) + Send + Sync>;

/// The AI this computer has. The app implements it over the user's own settings.
#[async_trait]
pub trait HostAiProvider: Send + Sync {
    /// Whether the owner shares this service. Read again for every request.
    fn shares(&self, service: AiService) -> bool;

    /// Must not start programs or use the network: it runs for every connection.
    fn state(&self, service: AiService) -> ServiceState;

    async fn text(&self, job: TextJob) -> Result<Answer<String>, RemoteError>;

    async fn judge(
        &self,
        state: Value,
        questions: Value,
        timeout: Duration,
    ) -> Result<Answer<Value>, RemoteError>;

    async fn ask(&self, job: AskJob) -> Result<AskAnswer, RemoteError>;

    async fn write_up(&self, job: WriteUpJob) -> Result<WriteUpAnswer, RemoteError>;

    /// One pass of the meeting note taker. Returns `{ok, recorded_ops, error, usage}`.
    async fn meeting_turn(
        &self,
        request: Value,
        activity: ActivitySink,
    ) -> Result<Value, RemoteError>;

    /// Returns `{markdown, title, sources, usage}`.
    async fn meeting_report(&self, request: Value) -> Result<Value, RemoteError>;

    fn can_tell_speakers(&self) -> bool;

    /// The voice in `audio` as numbers, or `None` when it is too short to tell.
    async fn speaker_embedding(&self, audio: Vec<f32>) -> Result<Option<Vec<f32>>, RemoteError>;
}

/// Whether `op` is one of the AI requests this module answers.
#[must_use]
pub fn is_ai_op(op: &str) -> bool {
    service_of(op).is_some()
}

/// Which kind of work an op counts as in the host's statistics, for the ops that start work.
#[must_use]
pub fn stat_kind(op: &str) -> Option<&'static str> {
    Some(match op {
        "text_generate" | "text_cleanup" => "text_cleanup",
        "fast_judge" => "fast_judge",
        "walkthrough_writeup_start" => "walkthrough",
        "agent_ask" => "agent_ask",
        "speaker_embed" | "meeting_agent_turn" | "meeting_custom_report" => "meeting_ai",
        _ => return None,
    })
}

fn service_of(op: &str) -> Option<AiService> {
    Some(match op {
        "text_generate" | "text_cleanup" => AiService::TextCleanup,
        "fast_judge" => AiService::FastJudgments,
        "walkthrough_writeup_start"
        | "walkthrough_writeup_put"
        | "walkthrough_writeup_status"
        | "walkthrough_writeup_cancel" => AiService::WalkthroughWriteup,
        "agent_ask" | "agent_ask_cancel" => AiService::AgentAsk,
        "speaker_embed"
        | "meeting_agent_turn"
        | "meeting_custom_report"
        | "meeting_agent_status"
        | "meeting_agent_cancel" => AiService::MeetingAi,
        _ => return None,
    })
}

/// Collecting or stopping work already accepted stays possible after the owner turns it off.
fn needs_sharing(op: &str) -> bool {
    !matches!(
        op,
        "walkthrough_writeup_status"
            | "walkthrough_writeup_cancel"
            | "meeting_agent_status"
            | "meeting_agent_cancel"
            | "agent_ask_cancel"
    )
}

struct Shot {
    name: String,
    size: usize,
    sha256: String,
    received: usize,
}

impl Shot {
    fn done(&self) -> bool {
        self.received == self.size
    }
}

/// A walkthrough waiting for its screenshots, in a folder that goes when this does.
struct Staged {
    folder: tempfile::TempDir,
    job: WriteUpJob,
    shots: Vec<Shot>,
}

struct Job {
    device_id: String,
    kind: &'static str,
    /// `staging`, `running`, `done`, `completed`, `failed` or `canceled`.
    status: &'static str,
    label: ServiceState,
    staged: Option<Staged>,
    activity: Vec<Value>,
    result: Option<Value>,
    error: Option<String>,
    touched: Instant,
    task: Option<AbortHandle>,
}

const WRITE_UP: &str = "write_up";

/// Answers the AI requests of paired computers.
pub struct HostAi {
    provider: Arc<dyn HostAiProvider>,
    host_name: String,
    lane: Semaphore,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
    /// Quick answers in progress: who asked, and what stops them.
    asks: ActiveAsks,
}

impl HostAi {
    #[must_use]
    pub fn new(provider: Arc<dyn HostAiProvider>, host_name: impl Into<String>) -> Self {
        Self {
            provider,
            host_name: host_name.into(),
            lane: Semaphore::new(MAX_ACTIVE_REQUESTS),
            jobs: Arc::default(),
            asks: Mutex::default(),
        }
    }

    /// What `ready` says about these services: switches for `capabilities`, names for `ai`.
    #[must_use]
    pub fn advertised(&self) -> (Map<String, Value>, Value) {
        let mut capabilities = Map::new();
        let mut services = Map::new();
        for service in AiService::ALL {
            let on = self.provider.shares(service);
            let state = if on {
                self.provider.state(service)
            } else {
                ServiceState::default()
            };
            if service == AiService::MeetingAi {
                // Meeting notes and voices are one switch with two answers, and say only that.
                capabilities.insert("meeting_ai".into(), json!(on && state.available));
                capabilities.insert(
                    "speaker_diarization".into(),
                    json!(on && self.provider.can_tell_speakers()),
                );
                continue;
            }
            capabilities.insert(service.key().into(), json!(on));
            let mut about = json!({ "enabled": on, "available": on && state.available });
            if on {
                about["label"] = json!(state.label);
                match service {
                    AiService::WalkthroughWriteup => about["agent"] = json!(state.provider),
                    AiService::AgentAsk => {
                        about["agents"] = json!(
                            Some(state.provider)
                                .filter(|p| !p.is_empty())
                                .into_iter()
                                .collect::<Vec<_>>()
                        );
                    }
                    _ => {
                        about["provider"] = json!(state.provider);
                        about["model"] = json!(state.model);
                    }
                }
            }
            services.insert(service.key().into(), about);
        }
        (capabilities, Value::Object(services))
    }

    /// Whether anything is being worked on for someone.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.lane.available_permits() < MAX_ACTIVE_REQUESTS
            || self.lock_jobs().values().any(|j| j.status == "running")
    }

    /// Answer one request. Dropping the future stops the work it waits for.
    pub async fn handle(
        &self,
        op: &str,
        header: &Value,
        payload: &[u8],
        device: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        let service = service_of(op)
            .ok_or_else(|| refused("unsupported", format!("Unknown AI operation: '{op}'")))?;
        if needs_sharing(op) && !self.provider.shares(service) {
            return Err(not_shared(&self.host_name, service));
        }
        let _slot = if stat_kind(op).is_some() {
            let slot = tokio::time::timeout(REQUEST_QUEUE_WAIT, self.lane.acquire()).await;
            Some(
                slot.ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| busy("The host AI service is busy. Try again shortly."))?,
            )
        } else {
            None
        };
        // These two carry bytes, not JSON.
        match op {
            "walkthrough_writeup_put" => return self.put_shot(header, payload, device),
            "speaker_embed" => return self.speaker_embed(payload).await,
            _ => {}
        }
        let request = merge_json(header, payload)?;
        match op {
            "text_generate" | "text_cleanup" => self.text(&request).await,
            "fast_judge" => self.judge(&request).await,
            "agent_ask" => self.ask(&request, device).await,
            "agent_ask_cancel" => self.cancel_ask(&request, device),
            "walkthrough_writeup_start" => self.start_write_up(&request, device),
            "meeting_agent_turn" => self.start_meeting_job(request, device, "agent_turn"),
            "meeting_custom_report" => self.start_meeting_job(request, device, "custom_report"),
            "walkthrough_writeup_status" | "meeting_agent_status" => {
                self.status(&request, device, service)
            }
            _ => self.cancel(&request, device, service),
        }
    }

    // ---- text, judgments and quick answers ----

    async fn text(&self, request: &Value) -> Result<Value, RemoteError> {
        let text = match &request["text"] {
            Value::Null => &request["user_prompt"],
            text => text,
        };
        let text = text
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| invalid("Text to process must be a non-empty string."))?;
        limit(text, MAX_AI_TEXT_CHARS, "Text")?;
        let system_prompt = optional_text(request, "system_prompt")?;
        limit(&system_prompt, MAX_AI_PROMPT_CHARS, "System prompt")?;
        let reasoning = match &request["reasoning"] {
            Value::Null => None,
            Value::String(level)
                if serde_json::from_value::<ow_core::ReasoningEffort>(json!(level)).is_ok() =>
            {
                Some(level.clone())
            }
            _ => return Err(invalid("Invalid reasoning level.")),
        };
        let timeout = seconds(&request["timeout_s"], 60.0, 1.0, 300.0)?;
        let deadline = seconds(&request["deadline_s"], timeout.as_secs_f64(), 1.0, 300.0)?;
        let started = Instant::now();
        let answer = self
            .provider
            .text(TextJob {
                text: text.to_owned(),
                system_prompt,
                reasoning,
                timeout,
                deadline,
            })
            .await?;
        Ok(json!({
            "text": answer.value,
            "provider": answer.provider,
            "model": answer.model,
            "host_ms": elapsed_ms(started),
        }))
    }

    async fn judge(&self, request: &Value) -> Result<Value, RemoteError> {
        let state = request
            .get("state")
            .ok_or_else(|| invalid("Fast judgment request requires state."))?;
        let questions = request["questions"]
            .as_object()
            .filter(|q| !q.is_empty())
            .ok_or_else(|| {
                invalid("Fast judgment request requires a non-empty questions object.")
            })?;
        for (name, question) in questions {
            if !matches!(question["type"].as_str(), Some("noul" | "choice" | "score")) {
                return Err(invalid(format!("Unsupported question type on '{name}'.")));
            }
        }
        let size =
            state.to_string().chars().count() + request["questions"].to_string().chars().count();
        if size > MAX_JUDGE_CHARS {
            return Err(refused(
                "too_large",
                format!("Fast judgment state exceeds the {MAX_JUDGE_CHARS} character bound."),
            ));
        }
        let timeout = seconds(&request["timeout_s"], 30.0, 0.5, 60.0)?;
        let started = Instant::now();
        let answer = self
            .provider
            .judge(state.clone(), request["questions"].clone(), timeout)
            .await?;
        Ok(json!({
            "answers": answer.value,
            "provider": answer.provider,
            "model": answer.model,
            "host_ms": elapsed_ms(started),
        }))
    }

    async fn ask(&self, request: &Value, device: &PairedDevice) -> Result<Value, RemoteError> {
        let text = request["text"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| invalid("Question text must be a non-empty string."))?;
        limit(text, MAX_ASK_CHARS, "Question")?;
        let model = optional_text(request, "model")?;
        if model.chars().count() > 200
            || !model
                .chars()
                .all(|c| c.is_alphanumeric() || "_.:/@[]+-".contains(c))
        {
            return Err(invalid("Invalid model name."));
        }
        let ask_id = match &request["ask_id"] {
            Value::Null => Uuid::new_v4().simple().to_string(),
            id => safe_id(id, "ask_id")?,
        };
        let job = AskJob {
            agent: optional_text(request, "agent")?,
            text: text.to_owned(),
            model,
            timeout: seconds(&request["timeout_s"], 120.0, 1.0, 300.0)?,
        };
        let stop = Arc::new(tokio::sync::Notify::new());
        let key = (device.id.clone(), ask_id.clone());
        {
            let mut asks = self
                .asks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let std::collections::hash_map::Entry::Vacant(entry) = asks.entry(key.clone()) else {
                return Err(invalid("This question is already running."));
            };
            entry.insert(stop.clone());
        }
        let _listed = ListedAsk {
            asks: &self.asks,
            key,
        };
        let started = Instant::now();
        let answer = tokio::select! {
            biased;
            () = stop.notified() => AskAnswer {
                message: "Canceled".to_owned(),
                stopped: true,
                ..AskAnswer::default()
            },
            result = tokio::time::timeout(job.timeout, self.provider.ask(job)) => match result {
                Ok(answer) => answer?,
                Err(_) => AskAnswer {
                    message: "The coding agent took too long to answer.".to_owned(),
                    ..AskAnswer::default()
                },
            },
        };
        Ok(json!({
            "ok": answer.ok,
            "output": answer.output,
            "message": answer.message,
            "stopped": answer.stopped,
            "agent": answer.agent,
            "ask_id": ask_id,
            "host_ms": elapsed_ms(started),
        }))
    }

    fn cancel_ask(&self, request: &Value, device: &PairedDevice) -> Result<Value, RemoteError> {
        let id = safe_id(&request["ask_id"], "ask_id")?;
        let asks = self
            .asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mine = asks.get(&(device.id.clone(), id.clone()));
        if let Some(stop) = mine {
            stop.notify_one();
        }
        Ok(json!({ "ask_id": id, "canceled": mine.is_some() }))
    }

    async fn speaker_embed(&self, payload: &[u8]) -> Result<Value, RemoteError> {
        let audio = payload_audio(payload)?;
        if audio.len() > MAX_SPEAKER_AUDIO_S * SAMPLE_RATE as usize {
            return Err(invalid("Speaker embedding audio segment is too long."));
        }
        let embedding = self.provider.speaker_embedding(audio).await?;
        Ok(json!({
            "dim": embedding.as_ref().map_or(0, Vec::len),
            "embedding": embedding,
        }))
    }

    // ---- walkthrough write-ups ----

    fn start_write_up(&self, request: &Value, device: &PairedDevice) -> Result<Value, RemoteError> {
        if !request["job_id"].is_null() {
            // Every screenshot has arrived.
            let id = safe_id(&request["job_id"], "job_id")?;
            let mut jobs = self.lock_jobs();
            let job = own_job(&mut jobs, &id, device, AiService::WalkthroughWriteup)?;
            if job.status == "staging" {
                if job.staged.iter().any(|s| s.shots.iter().any(|x| !x.done())) {
                    return Err(invalid(
                        "Not all walkthrough screenshots have been uploaded yet.",
                    ));
                }
                self.run_write_up(&mut jobs, &id)?;
            }
            return Ok(jobs.get(&id).map_or(Value::Null, |job| job.report(&id, 0)));
        }
        let label = self.provider.state(AiService::WalkthroughWriteup);
        if !label.available {
            return Err(refused(
                "unavailable",
                format!(
                    "No local write-up agent is configured on {}.",
                    self.host_name
                ),
            ));
        }
        let staged = stage(request)?;
        let stage_only = request["stage_only"].as_bool().unwrap_or(false);
        if !stage_only && let Some(missing) = staged.shots.iter().find(|s| !s.done()) {
            return Err(invalid(format!(
                "Missing inline PNG data for {}.",
                missing.name
            )));
        }
        let id = Uuid::new_v4().simple().to_string();
        let mut jobs = self.lock_jobs();
        let waiting = jobs.values().filter(|j| j.status == "staging").count();
        if stage_only && waiting >= MAX_STAGED_WRITE_UPS {
            return Err(busy(
                "Too many walkthrough uploads are in progress on the host.",
            ));
        }
        let mut job = Job::new(device, WRITE_UP, "staging", label);
        job.staged = Some(staged);
        if stage_only {
            // A lost first reply leaves the client without a job ID to cancel.
            // Expire the upload even if no other request ever visits the table.
            let expiry = expire_upload(Arc::downgrade(&self.jobs), id.clone(), JOB_TTL);
            job.task = Some(tokio::spawn(expiry).abort_handle());
        }
        jobs.insert(id.clone(), job);
        if !stage_only && let Err(err) = self.run_write_up(&mut jobs, &id) {
            jobs.remove(&id);
            return Err(err);
        }
        Ok(jobs.get(&id).map_or(Value::Null, |job| job.report(&id, 0)))
    }

    fn run_write_up(&self, jobs: &mut HashMap<String, Job>, id: &str) -> Result<(), RemoteError> {
        let running = jobs
            .values()
            .filter(|j| j.kind == WRITE_UP && j.status == "running")
            .count();
        if running >= MAX_RUNNING_WRITE_UPS {
            return Err(busy(
                "Too many walkthrough write-ups are already running on the host.",
            ));
        }
        let Some(job) = jobs.get_mut(id) else {
            return Ok(());
        };
        let Some(staged) = job.staged.take() else {
            return Ok(());
        };
        if let Some(expiry) = job.task.take() {
            expiry.abort();
        }
        job.status = "running";
        job.touched = Instant::now();
        let provider = Arc::clone(&self.provider);
        let (table, id) = (Arc::downgrade(&self.jobs), id.to_owned());
        let task = tokio::spawn(async move {
            let started = Instant::now();
            // The folder stays until the writer is done with it, then goes.
            let Staged { folder, job, .. } = staged;
            let result = provider.write_up(job).await.map(|answer| {
                json!({
                    "markdown": answer.markdown,
                    "look": {
                        "text_color": answer.text_color,
                        "heading_color": answer.heading_color,
                        "font": answer.font,
                    },
                    "host_ms": elapsed_ms(started),
                })
            });
            drop(folder);
            finish(&table, &id, "done", result);
        });
        job.task = Some(task.abort_handle());
        Ok(())
    }

    fn put_shot(
        &self,
        header: &Value,
        payload: &[u8],
        device: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        let id = safe_id(&header["job_id"], "job_id")?;
        let name = shot_name(&header["name"])?;
        let offset = header["offset"]
            .as_u64()
            .ok_or_else(|| invalid("Invalid screenshot chunk offset."))?;
        if payload.len() > SHOT_CHUNK_BYTES {
            return Err(invalid("Screenshot chunk is too large."));
        }
        let mut jobs = self.lock_jobs();
        let job = own_job(&mut jobs, &id, device, AiService::WalkthroughWriteup)?;
        let Some(staged) = job.staged.as_mut().filter(|_| job.status == "staging") else {
            return Err(invalid("Walkthrough job is no longer accepting uploads."));
        };
        let path = staged.folder.path().join(&name);
        let shot = staged
            .shots
            .iter_mut()
            .find(|s| s.name == name)
            .ok_or_else(|| invalid(format!("Undeclared screenshot: {name}.")))?;
        if !shot.done() {
            if offset != shot.received as u64 {
                return Err(invalid(format!(
                    "Unexpected chunk offset for {name}: expected {}.",
                    shot.received
                )));
            }
            if shot.received + payload.len() > shot.size {
                return Err(invalid(format!("{name} exceeds its declared size.")));
            }
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?
                .write_all(payload)?;
            shot.received += payload.len();
            if shot.done() {
                let bytes = std::fs::read(&path)?;
                if !bytes.starts_with(PNG_MAGIC) || sha256_hex(&bytes) != shot.sha256 {
                    let _ = std::fs::remove_file(&path);
                    shot.received = 0;
                    return Err(invalid(format!("{name} arrived damaged; please retry.")));
                }
            }
        }
        let (received, done) = (shot.received, shot.done());
        let ready = staged.shots.iter().all(Shot::done);
        job.touched = Instant::now();
        if ready && header["start"].as_bool() == Some(true) {
            self.run_write_up(&mut jobs, &id)?;
        }
        Ok(json!({
            "job_id": id,
            "name": name,
            "received": received,
            "done": done,
            "status": jobs.get(&id).map_or("staging", |j| j.status),
        }))
    }

    // ---- meetings ----

    fn start_meeting_job(
        &self,
        request: Value,
        device: &PairedDevice,
        kind: &'static str,
    ) -> Result<Value, RemoteError> {
        if !request["state_snapshot"].is_object() {
            return Err(invalid("state_snapshot must be an object."));
        }
        let lines = if kind == "agent_turn" {
            let id = request["meeting_id"].as_str().unwrap_or_default();
            if id.trim().is_empty() || id.chars().count() > 128 {
                return Err(invalid("A valid meeting_id is required."));
            }
            "new_segments"
        } else {
            if request["request"]
                .as_str()
                .is_none_or(|r| r.trim().is_empty())
            {
                return Err(invalid("Describe the report you want."));
            }
            "segments"
        };
        if !request[lines]
            .as_array()
            .is_some_and(|all| all.iter().all(Value::is_object))
        {
            return Err(invalid(format!(
                "{lines} must be a list of segment objects."
            )));
        }
        let label = self.provider.state(AiService::MeetingAi);
        if !label.available {
            return Err(refused(
                "unavailable",
                "No meeting intelligence agent is configured on the host.",
            ));
        }
        let id = Uuid::new_v4().simple().to_string();
        let mut jobs = self.lock_jobs();
        let mine = jobs
            .values()
            .filter(|j| j.device_id == device.id && j.kind != WRITE_UP && j.status == "running")
            .count();
        if mine >= MAX_MEETING_JOBS_PER_DEVICE {
            return Err(busy(
                "Too many meeting AI jobs are already running for this computer.",
            ));
        }
        let mut job = Job::new(device, kind, "running", label);
        let provider = Arc::clone(&self.provider);
        let (table, job_id) = (Arc::downgrade(&self.jobs), id.clone());
        let task = tokio::spawn(async move {
            let result = if kind == "agent_turn" {
                let (seen, by) = (table.clone(), job_id.clone());
                let activity: ActivitySink = Arc::new(move |tick| {
                    if let Some(jobs) = seen.upgrade()
                        && let Some(job) = lock(&jobs).get_mut(&by)
                        && job.activity.len() < MAX_ACTIVITY_TICKS
                    {
                        job.activity.push(tick);
                    }
                });
                provider.meeting_turn(request, activity).await
            } else {
                provider.meeting_report(request).await
            };
            finish(&table, &job_id, "completed", result);
        });
        job.task = Some(task.abort_handle());
        jobs.insert(id.clone(), job);
        Ok(json!({ "job_id": id, "kind": kind, "status": "running" }))
    }

    // ---- jobs ----

    fn status(
        &self,
        request: &Value,
        device: &PairedDevice,
        service: AiService,
    ) -> Result<Value, RemoteError> {
        let id = safe_id(&request["job_id"], "job_id")?;
        let mut jobs = self.lock_jobs();
        let job = own_job(&mut jobs, &id, device, service)?;
        job.touched = Instant::now();
        let seen = request["activity_cursor"].as_u64().unwrap_or(0);
        Ok(job.report(&id, usize::try_from(seen).unwrap_or(usize::MAX)))
    }

    fn cancel(
        &self,
        request: &Value,
        device: &PairedDevice,
        service: AiService,
    ) -> Result<Value, RemoteError> {
        let id = safe_id(&request["job_id"], "job_id")?;
        let mut jobs = self.lock_jobs();
        let job = own_job(&mut jobs, &id, device, service)?;
        if matches!(job.status, "staging" | "running") {
            job.stop();
        }
        Ok(json!({ "job_id": id, "canceled": true, "status": job.status }))
    }

    /// The jobs, without the finished and abandoned ones nobody came back for.
    fn lock_jobs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Job>> {
        let mut jobs = lock(&self.jobs);
        jobs.retain(|_, job| job.status == "running" || job.touched.elapsed() < JOB_TTL);
        jobs
    }
}

impl Drop for HostAi {
    fn drop(&mut self) {
        for job in lock(&self.jobs).values_mut() {
            job.stop();
        }
    }
}

impl Job {
    fn new(
        device: &PairedDevice,
        kind: &'static str,
        status: &'static str,
        label: ServiceState,
    ) -> Self {
        Self {
            device_id: device.id.clone(),
            kind,
            status,
            label,
            staged: None,
            activity: Vec::new(),
            result: None,
            error: None,
            touched: Instant::now(),
            task: None,
        }
    }

    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.staged = None;
        self.status = "canceled";
        self.error = Some("Canceled.".to_owned());
        self.touched = Instant::now();
    }

    fn report(&self, id: &str, seen: usize) -> Value {
        if self.kind != WRITE_UP {
            return json!({
                "job_id": id,
                "kind": self.kind,
                "status": self.status,
                "activity": self.activity.get(seen..).unwrap_or_default(),
                "next_activity_cursor": self.activity.len(),
                "result": self.result,
                "error": self.error,
            });
        }
        let mut report = json!({
            "job_id": id,
            "status": self.status,
            "agent": self.label.provider,
            "agent_name": self.label.label,
        });
        if let (Some(all), Some(Value::Object(result))) = (report.as_object_mut(), &self.result) {
            all.extend(result.clone());
        }
        if self.status == "failed" {
            report["error"] = json!(self.error);
        }
        report
    }
}

type ActiveAsks = Mutex<HashMap<(String, String), Arc<tokio::sync::Notify>>>;

/// Takes a quick answer off the list however it ends.
struct ListedAsk<'a> {
    asks: &'a ActiveAsks,
    key: (String, String),
}

impl Drop for ListedAsk<'_> {
    fn drop(&mut self) {
        self.asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

fn lock(jobs: &Mutex<HashMap<String, Job>>) -> std::sync::MutexGuard<'_, HashMap<String, Job>> {
    jobs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn expire_upload(jobs: Weak<Mutex<HashMap<String, Job>>>, id: String, ttl: Duration) {
    let mut remaining = ttl;
    loop {
        tokio::time::sleep(remaining).await;
        let Some(table) = jobs.upgrade() else { return };
        let mut table = lock(&table);
        let Some(upload) = table.get(&id).filter(|job| job.status == "staging") else {
            return;
        };
        remaining = ttl.saturating_sub(upload.touched.elapsed());
        if remaining.is_zero() {
            table.remove(&id);
            return;
        }
    }
}

fn finish(
    jobs: &Weak<Mutex<HashMap<String, Job>>>,
    id: &str,
    done: &'static str,
    result: Result<Value, RemoteError>,
) {
    let Some(jobs) = jobs.upgrade() else { return };
    let mut jobs = lock(&jobs);
    let Some(job) = jobs.get_mut(id).filter(|j| j.status == "running") else {
        return;
    };
    job.task = None;
    job.touched = Instant::now();
    match result {
        Ok(value) => {
            job.status = done;
            job.result = Some(value);
        }
        Err(err) => {
            job.status = "failed";
            job.error = Some(err.to_string());
        }
    }
}

fn own_job<'a>(
    jobs: &'a mut HashMap<String, Job>,
    id: &str,
    device: &PairedDevice,
    service: AiService,
) -> Result<&'a mut Job, RemoteError> {
    jobs.get_mut(id)
        .filter(|j| j.device_id == device.id)
        .filter(|j| match service {
            AiService::WalkthroughWriteup => j.kind == WRITE_UP,
            AiService::MeetingAi => j.kind != WRITE_UP,
            _ => false,
        })
        .ok_or_else(|| RemoteError::NotFound("Unknown job.".to_owned()))
}

/// Check a walkthrough and put it and any screenshots it carries in a folder of its own.
fn stage(request: &Value) -> Result<Staged, RemoteError> {
    let markdown = request["markdown"]
        .as_str()
        .filter(|m| !m.trim().is_empty())
        .ok_or_else(|| invalid("Walkthrough markdown must be a non-empty string."))?;
    if markdown.len() > MAX_MARKDOWN_BYTES {
        return Err(refused(
            "too_large",
            "Walkthrough markdown exceeds the host size limit.",
        ));
    }
    let instructions = optional_text(request, "instructions")?;
    limit(
        &instructions,
        MAX_AI_PROMPT_CHARS,
        "Walkthrough instructions",
    )?;
    let duration_s = match &request["duration_s"] {
        Value::Null => 0.0,
        value => value
            .as_f64()
            .filter(|s| *s >= 0.0)
            .ok_or_else(|| invalid("Invalid walkthrough duration."))?,
    };
    let list = |key: &str, most: usize, what: &str| match &request[key] {
        Value::Null => Ok(Vec::new()),
        Value::Array(all) if all.len() <= most => Ok(all.clone()),
        _ => Err(invalid(format!("Invalid or too many walkthrough {what}."))),
    };
    let mut notes = Vec::new();
    for note in list("notes", MAX_NOTES, "notes")? {
        let (Some(text), Some(section)) = (note["text"].as_str(), note["section"].as_u64()) else {
            return Err(invalid("Invalid walkthrough note entry."));
        };
        if text.chars().count() > MAX_NOTE_CHARS {
            return Err(invalid("Invalid walkthrough note entry."));
        }
        if !text.trim().is_empty() {
            notes.push((
                text.trim().to_owned(),
                usize::try_from(section).unwrap_or(usize::MAX),
            ));
        }
    }

    let folder = tempfile::Builder::new()
        .prefix("openwhisper-remote-wu-")
        .tempdir()?;
    std::fs::write(folder.path().join("walkthrough.md"), markdown)?;
    let mut shots: Vec<Shot> = Vec::new();
    let mut total = markdown.len();
    for item in list("shots", MAX_SHOTS, "screenshots")? {
        let name = shot_name(&item["name"])?;
        if shots.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            return Err(invalid(format!("Duplicate screenshot name: {name}")));
        }
        let shot = if let Some(data) = item["data_b64"].as_str() {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| invalid(format!("Invalid base64 data for {name}.")))?;
            if bytes.len() > MAX_SHOT_BYTES || !bytes.starts_with(PNG_MAGIC) {
                return Err(invalid(format!("{name} is not a valid PNG screenshot.")));
            }
            std::fs::write(folder.path().join(&name), &bytes)?;
            Shot {
                name,
                size: bytes.len(),
                sha256: sha256_hex(&bytes),
                received: bytes.len(),
            }
        } else {
            let size = item["size"]
                .as_u64()
                .and_then(|s| usize::try_from(s).ok())
                .filter(|s| (PNG_MAGIC.len()..=MAX_SHOT_BYTES).contains(s))
                .ok_or_else(|| invalid(format!("Invalid declared size for {name}.")))?;
            let sha256 = item["sha256"]
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| invalid(format!("Invalid declared sha256 for {name}.")))?;
            Shot {
                name,
                size,
                sha256: sha256.to_ascii_lowercase(),
                received: 0,
            }
        };
        total += shot.size;
        if total > MAX_SHOTS_TOTAL_BYTES {
            return Err(refused(
                "too_large",
                "Walkthrough screenshots exceed the host size limit.",
            ));
        }
        shots.push(shot);
    }
    Ok(Staged {
        job: WriteUpJob {
            folder: folder.path().to_owned(),
            markdown: markdown.to_owned(),
            shots: shots.iter().map(|s| s.name.clone()).collect(),
            instructions,
            follow_notes: request["follow_notes"].as_bool().unwrap_or(false),
            notes,
            duration_s,
        },
        folder,
        shots,
    })
}

/// A request's fields: its header, over any JSON object sent as the payload.
fn merge_json(header: &Value, payload: &[u8]) -> Result<Value, RemoteError> {
    if payload.is_empty() {
        return Ok(header.clone());
    }
    if payload.len() > MAX_AI_JSON_BYTES {
        return Err(invalid("Request JSON payload is too large"));
    }
    let mut body: Value = serde_json::from_slice(payload)
        .map_err(|_| invalid("Request payload is not valid JSON"))?;
    let (Some(all), Some(own)) = (body.as_object_mut(), header.as_object()) else {
        return Err(invalid("Request JSON payload must be an object"));
    };
    all.extend(own.clone());
    Ok(body)
}

fn optional_text(request: &Value, key: &str) -> Result<String, RemoteError> {
    match &request[key] {
        Value::Null => Ok(String::new()),
        Value::String(text) => Ok(text.clone()),
        _ => Err(invalid(format!("{key} must be a string."))),
    }
}

fn limit(text: &str, most: usize, what: &str) -> Result<(), RemoteError> {
    if text.chars().count() > most {
        return Err(refused(
            "too_large",
            format!("{what} exceeds the host limit of {most} characters."),
        ));
    }
    Ok(())
}

fn seconds(raw: &Value, usual: f64, least: f64, most: f64) -> Result<Duration, RemoteError> {
    let wanted = match raw {
        Value::Null => usual,
        value => value
            .as_f64()
            .filter(|s| *s > 0.0)
            .ok_or_else(|| invalid("Timeout must be positive."))?,
    };
    Ok(Duration::from_secs_f64(wanted.clamp(least, most)))
}

fn safe_id(raw: &Value, what: &str) -> Result<String, RemoteError> {
    raw.as_str()
        .filter(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("Invalid {what}.")))
}

/// A plain PNG file name. Nothing that could name another folder or a Windows device.
fn shot_name(raw: &Value) -> Result<String, RemoteError> {
    let name = raw.as_str().unwrap_or_default();
    let stem = name.len().checked_sub(4).and_then(|end| {
        name.get(end..)
            .filter(|ext| ext.eq_ignore_ascii_case(".png"))
            .and_then(|_| name.get(..end))
    });
    let plain = stem.is_some_and(|stem| {
        (1..=120).contains(&stem.len())
            && stem.starts_with(|c: char| c.is_ascii_alphanumeric())
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !is_device_name(stem)
    });
    if plain {
        Ok(name.to_owned())
    } else {
        Err(invalid("Invalid walkthrough screenshot file name."))
    }
}

fn is_device_name(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or_default();
    let upper = first.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.ends_with(|c: char| c.is_ascii_digit()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode_lower(&Sha256::digest(bytes))
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn abandoned_upload_expires_without_another_request_or_removing_a_running_job() {
        let device: PairedDevice = serde_json::from_value(json!({
            "id":"mine", "name":"Laptop", "token_sha256":"", "paired_at":"", "last_seen":"", "via":"code"
        })).unwrap();
        let staged = stage(&json!({"markdown":"unfinished"})).unwrap();
        let folder = staged.job.folder.clone();
        let mut upload = Job::new(&device, WRITE_UP, "staging", ServiceState::default());
        upload.staged = Some(staged);
        let running = Job::new(&device, WRITE_UP, "running", ServiceState::default());
        let jobs = Arc::new(Mutex::new(HashMap::from([
            ("upload".into(), upload),
            ("running".into(), running),
        ])));
        for id in ["upload", "running"] {
            expire_upload(Arc::downgrade(&jobs), id.into(), Duration::ZERO).await;
        }
        assert!(!folder.exists());
        let jobs = lock(&jobs);
        assert!(!jobs.contains_key("upload"));
        assert!(jobs.contains_key("running"));
    }
}
