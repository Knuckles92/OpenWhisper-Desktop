//! AI work asked of a paired host, over real loopback TLS.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ow_engine::backend::FakeSpeechBackend;
use ow_remote::RemoteError;
use ow_remote::ai_client::{RemoteAi, RemoteWriteUp};
use ow_remote::ai_host::{
    ActivitySink, AiService, Answer, AskAnswer, AskJob, HostAi, HostAiProvider, ServiceState,
    TextJob, WriteUpAnswer, WriteUpJob,
};
use ow_remote::client::{RemoteClient, RemoteConnection};
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::stats::{HostStatsSink, HostWork};
use ow_remote::tls::HostIdentity;
use serde_json::{Value, json};

#[derive(Default)]
struct FakeAi {
    off: AtomicBool,
    no_voices: AtomicBool,
    no_notes: AtomicBool,
    /// Work that is running now. Dropping it counts back down.
    running: Arc<AtomicUsize>,
    write_up: Mutex<Option<(WriteUpJob, usize)>>,
    writer_started: tokio::sync::Notify,
    ask_started: tokio::sync::Notify,
    answer_ready: tokio::sync::Notify,
}

struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakeAi {
    fn count(&self) -> Counted {
        self.running.fetch_add(1, Ordering::SeqCst);
        Counted(Arc::clone(&self.running))
    }
}

#[async_trait]
impl HostAiProvider for FakeAi {
    fn shares(&self, _: AiService) -> bool {
        !self.off.load(Ordering::SeqCst)
    }
    fn state(&self, service: AiService) -> ServiceState {
        ServiceState {
            available: service != AiService::MeetingAi || !self.no_notes.load(Ordering::SeqCst),
            provider: "ollama".into(),
            model: "small".into(),
            label: "Ollama · small".into(),
        }
    }
    async fn text(&self, job: TextJob) -> Result<Answer<String>, RemoteError> {
        let _running = self.count();
        if job.text == "wait" {
            std::future::pending::<()>().await;
        }
        Ok(Answer {
            value: format!("{}|{}", job.system_prompt, job.text.to_uppercase()),
            provider: "ollama".into(),
            model: "small".into(),
        })
    }
    async fn judge(
        &self,
        _: Value,
        questions: Value,
        _: Duration,
    ) -> Result<Answer<Value>, RemoteError> {
        let answers = questions
            .as_object()
            .unwrap()
            .keys()
            .map(|k| (k.clone(), json!(0.75)))
            .collect();
        Ok(Answer {
            value: Value::Object(answers),
            provider: "typesafe".into(),
            model: "jev".into(),
        })
    }
    async fn ask(&self, job: AskJob) -> Result<AskAnswer, RemoteError> {
        let _running = self.count();
        if job.text == "wait" {
            self.ask_started.notify_one();
            self.answer_ready.notified().await;
        }
        Ok(AskAnswer {
            ok: true,
            output: format!("You asked: {}", job.text),
            agent: "codex".into(),
            ..AskAnswer::default()
        })
    }
    async fn write_up(&self, job: WriteUpJob) -> Result<WriteUpAnswer, RemoteError> {
        let _running = self.count();
        let shot = std::fs::read(job.folder.join(&job.shots[0])).unwrap();
        let wait = job.markdown == "wait";
        *self.write_up.lock().unwrap() = Some((job, shot.len()));
        self.writer_started.notify_one();
        if wait {
            std::future::pending::<()>().await;
        }
        Ok(WriteUpAnswer {
            markdown: "# Written up".into(),
            font: "Georgia".into(),
            ..WriteUpAnswer::default()
        })
    }
    async fn meeting_turn(&self, _: Value, activity: ActivitySink) -> Result<Value, RemoteError> {
        let _running = self.count();
        activity(json!({ "kind": "thinking" }));
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(json!({ "ok": true, "recorded_ops": [{ "kind": "patch" }] }))
    }
    async fn meeting_report(&self, _: Value) -> Result<Value, RemoteError> {
        Err(RemoteError::Protocol("The model is down.".into()))
    }
    fn can_tell_speakers(&self) -> bool {
        !self.no_voices.load(Ordering::SeqCst)
    }
    async fn speaker_embedding(&self, audio: Vec<f32>) -> Result<Option<Vec<f32>>, RemoteError> {
        Ok((audio.len() > 100).then(|| vec![0.6, 0.8]))
    }
}

#[derive(Default)]
struct Stats(Mutex<Vec<HostWork>>, tokio::sync::Notify);

impl HostStatsSink for Stats {
    fn record(&self, work: HostWork) {
        self.0.lock().unwrap().push(work);
        self.1.notify_one();
    }
    fn snapshot(&self, _: &str) -> Result<Value, String> {
        Ok(json!({}))
    }
}

struct Pair {
    host: RemoteHostServer,
    ai: Arc<FakeAi>,
    stats: Arc<Stats>,
    client: RemoteAi,
    pairing: (ow_remote::ClientPairing, String),
}

async fn paired() -> Pair {
    let ai = Arc::new(FakeAi::default());
    let stats = Arc::new(Stats::default());
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let mut cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    cfg.ai = Some(Arc::new(HostAi::new(
        Arc::clone(&ai) as Arc<dyn HostAiProvider>,
        "Studio",
    )));
    cfg.stats = Some(Arc::clone(&stats) as Arc<dyn HostStatsSink>);
    let host = RemoteHostServer::start(cfg, Arc::new(FakeSpeechBackend::new()))
        .await
        .unwrap();
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let paired = RemoteClient::default()
        .pair_with_code("127.0.0.1", host.port(), "246810", "Laptop")
        .await
        .unwrap();
    let token = paired.token.clone();
    let pairing = paired.into_client_pairing("127.0.0.1", host.port());
    let saved = (pairing, token);
    let current = saved.clone();
    let client = RemoteAi::new(Arc::new(move || Some(current.clone())));
    Pair {
        host,
        ai,
        stats,
        client,
        pairing: saved,
    }
}

const SOON: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread")]
async fn a_host_cleans_judges_and_answers_for_a_paired_computer() {
    let p = paired().await;
    let done = p
        .client
        .text("hello there", "Tidy", Some("low"), SOON)
        .await;
    let done = done.unwrap();
    assert_eq!(done["text"], "Tidy|HELLO THERE");
    assert_eq!(done["model"], "small");
    let questions = json!({ "urgent": { "type": "noul", "instructions": "Is it urgent?" } });
    let judged = p.client.judge(&json!("Now!"), &questions, SOON).await;
    assert_eq!(judged.unwrap()["answers"]["urgent"], 0.75);
    let asked = p.client.ask("", "Why?", "", SOON).await.unwrap();
    assert_eq!(asked["output"], "You asked: Why?");
    let id = asked["ask_id"].as_str().unwrap();
    assert_eq!(id.len(), 16);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    let work = p.stats.0.lock().unwrap().clone();
    assert_eq!(
        work.iter().map(|w| w.kind).collect::<Vec<_>>(),
        ["text_cleanup", "fast_judge", "agent_ask"]
    );
    assert_eq!((work[0].words, work[0].device_name.as_str()), (2, "Laptop"));
    assert_eq!(work[0].engine_label, "small");

    let bad = p.client.text("hi", "", Some("very hard"), SOON).await;
    assert!(bad.unwrap_err().to_string().contains("reasoning"));
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_the_owner_turned_off_is_refused_at_once() {
    let p = paired().await;
    p.client.text("a", "", None, SOON).await.unwrap();
    // The open connection was told it was on. The host checks again anyway.
    p.ai.off.store(true, Ordering::SeqCst);
    let why = p.client.text("a", "", None, SOON).await.unwrap_err();
    assert_eq!(
        why.to_string(),
        "Studio isn't sharing AI cleanup and text rewrites. Turn it on in Settings → Remote \
         engine there."
    );
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_request_stops_the_host() {
    let p = paired().await;
    let waited = tokio::time::timeout(
        Duration::from_millis(400),
        p.client.text("wait", "", None, SOON),
    )
    .await;
    assert!(waited.is_err());
    let until = Instant::now() + SOON;
    while p.ai.running.load(Ordering::SeqCst) > 0 {
        assert!(Instant::now() < until, "the host kept working");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_walkthrough_arrives_with_its_pictures_and_leaves_nothing_behind() {
    let p = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let shot = dir.path().join("shot-01.png");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(2_500_000, 7);
    std::fs::write(&shot, &png).unwrap();
    let done = p
        .client
        .write_up(RemoteWriteUp {
            notes: Vec::new(),
            markdown: "# Spoken\n\n![](shot-01.png)".into(),
            shots: vec![shot],
            ..RemoteWriteUp::default()
        })
        .await
        .unwrap();
    assert_eq!(done["markdown"], "# Written up");
    assert_eq!(done["look"]["font"], "Georgia");
    assert_eq!(done["agent_name"], "Ollama · small");
    let (job, size) = p.ai.write_up.lock().unwrap().clone().unwrap();
    assert_eq!(size, png.len());
    assert!(!job.folder.exists(), "the walkthrough stayed on the host");
    p.host.stop().await;
}

fn unfinished_guide(dir: &tempfile::TempDir) -> RemoteWriteUp {
    let path = dir.path().join("shot-1.png");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(ow_remote::ai_host::SHOT_CHUNK_BYTES + 19, 7);
    std::fs::write(&path, png).unwrap();
    RemoteWriteUp {
        markdown: "wait".into(),
        shots: vec![path],
        ..Default::default()
    }
}

fn assert_canceled(result: Result<Value, RemoteError>) {
    assert!(
        matches!(result, Err(RemoteError::Request { code: Some(code), .. }) if code == "canceled")
    );
}

/// The host permits four concurrent staged guides. Reserve all four after
/// asynchronous cleanup, proving the abandoned upload isn't holding a slot.
async fn assert_staging_released(p: &Pair) {
    let conn = RemoteConnection::connect(&p.pairing.0, &p.pairing.1, Default::default())
        .await
        .unwrap();
    let mut ids = Vec::new();
    tokio::time::timeout(SOON, async {
        while ids.len() < 4 {
            let result = conn
                .request(
                    "walkthrough_writeup_start",
                    json!({"stage_only":true, "markdown":"probe"}),
                    &[],
                    Some(SOON),
                )
                .await;
            match result {
                Ok(response) => ids.push(response["job_id"].clone()),
                Err(RemoteError::Request {
                    code: Some(code), ..
                }) if code == "busy" => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(err) => panic!("could not stage a guide: {err}"),
            }
        }
    })
    .await
    .expect("previous upload remained staged");
    for id in ids {
        conn.request(
            "walkthrough_writeup_cancel",
            json!({"job_id":id}),
            &[],
            Some(SOON),
        )
        .await
        .unwrap();
    }
    assert!(p.ai.write_up.lock().unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_before_start_or_before_the_staging_reply_does_not_leave_an_upload() {
    let p = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let guide = unfinished_guide(&dir);
    assert_canceled(
        p.client
            .write_up_cancellable(guide.clone(), std::future::ready(()))
            .await,
    );
    assert!(p.stats.0.lock().unwrap().is_empty());
    // Statistics are recorded after staging and before the reply carries
    // the new job ID back to the client.
    let result = tokio::time::timeout(
        SOON,
        p.client.write_up_cancellable(guide, p.stats.1.notified()),
    )
    .await
    .unwrap();
    assert_canceled(result);
    assert_eq!(p.stats.0.lock().unwrap().len(), 1);
    assert_staging_released(&p).await;
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attachment_upload_stops_on_cancellation_or_a_different_pairing() {
    let p = paired().await;
    let replacement = paired().await;
    let dir = tempfile::tempdir().unwrap();
    for change_host in [false, true] {
        let original = p.pairing.clone();
        let other = replacement.pairing.clone();
        let reads = AtomicUsize::new(0);
        let cancel = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&cancel);
        let ai = RemoteAi::new(Arc::new(move || {
            // Initial destination, staging, first chunk, then second chunk.
            if reads.fetch_add(1, Ordering::SeqCst) >= 3 {
                if change_host {
                    return Some(other.clone());
                }
                signal.notify_one();
            }
            Some(original.clone())
        }));
        let result = tokio::time::timeout(
            SOON,
            ai.write_up_cancellable(unfinished_guide(&dir), cancel.notified()),
        )
        .await
        .unwrap();
        if change_host {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("paired computer changed")
            );
        } else {
            assert_canceled(result);
        }
        drop(ai);
        assert_staging_released(&p).await;
        assert!(replacement.host.connected_device_ids().is_empty());
    }
    p.host.stop().await;
    replacement.host.stop().await;
}

struct SavedHost {
    current: Arc<Mutex<(ow_remote::ClientPairing, String)>>,
    settings: Arc<std::sync::RwLock<ow_core::AppSettings>>,
}

impl SavedHost {
    fn replace(&self, replacement: &(ow_remote::ClientPairing, String)) {
        self.settings.write().unwrap().remote.remote_engine_client =
            Some(serde_json::from_value(json!(replacement.0)).unwrap());
        *self.current.lock().unwrap() = replacement.clone();
    }
}

fn routed_client(pairing: (ow_remote::ClientPairing, String)) -> (RemoteAi, SavedHost) {
    let mut profile = ow_core::AppSettings::default();
    profile.remote.remote_engine_client = Some(serde_json::from_value(json!(pairing.0)).unwrap());
    let current = Arc::new(Mutex::new(pairing));
    let selected = Arc::clone(&current);
    let settings = Arc::new(std::sync::RwLock::new(profile));
    let routes = ow_remote::HostRoutes::new(Arc::clone(&settings), |_| Ok(()), Vec::new);
    let client = RemoteAi::with_options(
        Arc::new(move || Some(selected.lock().unwrap().clone())),
        ow_remote::RemoteConnectOptions {
            routes: Some(Arc::new(routes)),
            ..Default::default()
        },
    );
    (client, SavedHost { current, settings })
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_stops_the_original_writer_even_after_unsharing_and_changing_hosts() {
    let p = paired().await;
    let replacement = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let (client, saved) = routed_client(p.pairing.clone());
    let cancel = async {
        p.ai.writer_started.notified().await;
        // A model switch retires the idle socket. Cleanup must establish a
        // fresh authenticated connection even though the profile now names B.
        p.host.bump_engine_identity();
        p.host.engine_changed();
        while !p.host.connected_device_ids().is_empty() {
            tokio::task::yield_now().await;
        }
        p.ai.off.store(true, Ordering::SeqCst);
        saved.replace(&replacement.pairing);
    };
    let result = tokio::time::timeout(
        SOON,
        client.write_up_cancellable(unfinished_guide(&dir), cancel),
    )
    .await
    .unwrap();
    assert_canceled(result);
    drop(client);
    let folder =
        p.ai.write_up
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .0
            .folder
            .clone();
    tokio::time::timeout(SOON, async {
        while p.ai.running.load(Ordering::SeqCst) != 0 || folder.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the canceled provider or its screenshots survived");
    assert!(replacement.host.connected_device_ids().is_empty());
    assert_eq!(
        saved.settings.read().unwrap().paired_fingerprint(),
        Some(replacement.pairing.0.fingerprint.as_str())
    );
    p.host.stop().await;
    replacement.host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_cannot_outlive_the_approved_pairing() {
    let p = paired().await;
    let replacement = paired().await;
    let (client, saved) = routed_client(p.pairing.clone());
    let bound = client.for_pairing(client.current_pairing().unwrap());
    let switch = async {
        p.ai.ask_started.notified().await;
        saved.replace(&replacement.pairing);
        p.ai.answer_ready.notify_one();
    };
    let (reply, ()) = tokio::time::timeout(SOON, async {
        tokio::join!(bound.ask("", "wait", "", SOON), switch)
    })
    .await
    .unwrap();
    assert!(matches!(reply, Err(RemoteError::InvalidInput(_))));
    assert!(bound.current_pairing().is_err());
    assert!(bound.ask("", "another", "", SOON).await.is_err());
    assert!(replacement.host.connected_device_ids().is_empty());
    assert!(replacement.stats.0.lock().unwrap().is_empty());
    p.host.stop().await;
    replacement.host.stop().await;
}

/// Exercise the original host dispatcher and its cancellation table. Only the
/// agent itself is a fake. Suppress disconnect propagation so closing the
/// first socket cannot accidentally pass this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OW_QT_PYTHON and OW_QT_SOURCE"]
async fn python_host_receives_cancel_for_original_question_after_pairing_changes() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let root = tempfile::tempdir().unwrap();
    let mut peer = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR", root.path())
        .env("HOME", root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg("-c")
        .arg(
            r#"
import json, sys
from pathlib import Path
from types import SimpleNamespace
from services.remote_asr.ai_host import HostAIServices
from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.tls import ensure_host_identity
from tests.fakes.remote import FakeEngine, ListStore
ids = []
def ask(agent, text, *, model, timeout_s, cancel):
    if text == "wait":
        assert timeout_s == 120
        Path("started").touch()
        assert cancel.wait(12)
        Path("stopped").touch()
        return SimpleNamespace(ok=False, stopped=True)
    assert timeout_s == 1
    return SimpleNamespace(ok=True, output="answer")
ai = HostAIServices(settings_loader=lambda: {"remote_host_agent_ask":True}, agent_ask_runner=ask)
def handle(op, header, payload, device, disconnect):
    if op == "agent_ask":
        body = json.loads(payload)
        ask_id = body["ask_id"]
        assert len(ask_id) == 16 and ask_id not in ids
        ids.append(ask_id)
        result = ai.handle(op, header, payload, device)
        if body["text"] == "legacy":
            result.pop("ask_id")
        elif body["text"] == "stale":
            result["ask_id"] = ids[0]
        return result
    assert op == "agent_ask_cancel" and not payload
    result = ai.handle(op, header, payload, device)
    if result["canceled"] and header["ask_id"] == ids[-1]:
        Path("canceled").touch()
    return result
engine, store = FakeEngine(), ListStore()
host = SpeechHost(engine_provider=lambda:engine, registry=DeviceRegistry(store.load,store.save),
                  identity=ensure_host_identity('host'), host_name='Python',
                  addresses=lambda:['127.0.0.1'], ai_handler=handle, ai_capabilities=ai.advertised)
try:
    port = host.start(port=0, bind='127.0.0.1', discovery_port=0)
    print(json.dumps({'port':port, 'code':host.open_pairing()}), flush=True)
    sys.stdin.readline()
finally:
    host.stop()
    ai.shutdown()
"#,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut greeting = String::new();
    BufReader::new(peer.stdout.take().unwrap())
        .read_line(&mut greeting)
        .unwrap();
    let ready: Value = serde_json::from_str(&greeting).unwrap();
    let port = ready["port"].as_u64().unwrap() as u16;
    let original = RemoteClient::default()
        .pair_with_code("127.0.0.1", port, ready["code"].as_str().unwrap(), "Laptop")
        .await
        .unwrap();
    let token = original.token.clone();
    let (client, saved) = routed_client((original.into_client_pairing("127.0.0.1", port), token));
    let bound = client.for_pairing(client.current_pairing().unwrap());
    let legacy = bound.ask("", "legacy", "", Duration::ZERO).await.unwrap();
    assert_eq!(legacy["output"], "answer");
    let stale = bound.ask("", "stale", "", Duration::ZERO).await;
    assert!(matches!(stale, Err(RemoteError::Protocol(_))));
    let replacement = paired().await;
    let question =
        tokio::spawn(async move { bound.ask("", "wait", "", Duration::from_secs(120)).await });
    let wait_for = async |name: &str| {
        tokio::time::timeout(SOON, async {
            while !root.path().join(name).exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    };
    wait_for("started").await;
    saved.replace(&replacement.pairing);
    question.abort();
    assert!(question.await.unwrap_err().is_cancelled());
    drop(client);
    wait_for("canceled").await;
    wait_for("stopped").await;
    assert!(replacement.host.connected_device_ids().is_empty());
    drop(peer.stdin.take());
    assert!(peer.wait().unwrap().success());
    replacement.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn late_cancellation_discards_an_already_written_answer() {
    let p = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let mut guide = unfinished_guide(&dir);
    guide.markdown = "finish immediately".into();
    let written = Arc::clone(&p.ai);
    let original = p.pairing.clone();
    let cancel = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::clone(&cancel);
    let client = RemoteAi::new(Arc::new(move || {
        // The writer has finished and its folder is gone. Cancel while the
        // client is collecting the answer, before it reaches the caller.
        if written
            .write_up
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(job, _)| !job.folder.exists())
        {
            signal.notify_one();
        }
        Some(original.clone())
    }));
    let reply = tokio::time::timeout(SOON, client.write_up_cancellable(guide, cancel.notified()))
        .await
        .unwrap();
    assert_canceled(reply);
    assert!(p.ai.write_up.lock().unwrap().is_some());
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn notes_and_voice_samples_need_their_own_offer_before_any_payload_leaves() {
    let p = paired().await;
    p.ai.no_voices.store(true, Ordering::SeqCst);
    let why = p.client.speaker_embedding(&[0.1; 200]).unwrap_err();
    assert!(why.to_string().contains("speaker identification"));
    p.ai.no_voices.store(false, Ordering::SeqCst);
    p.ai.no_notes.store(true, Ordering::SeqCst);
    let turn = json!({"meeting_id":"m", "state_snapshot":{}, "new_segments":[]});
    let why = p
        .client
        .meeting("meeting_agent_turn", turn, SOON, None)
        .await
        .unwrap_err();
    assert!(why.to_string().contains("meeting notes"));
    assert!(p.stats.0.lock().unwrap().is_empty());
    assert!(p.client.speaker_embedding(&[0.1; 200]).unwrap().is_some());
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_refusal_is_checked_again_when_the_host_starts_sharing() {
    let p = paired().await;
    p.ai.off.store(true, Ordering::SeqCst);
    assert_eq!(
        p.client.capabilities().await.unwrap()["text_cleanup"],
        false
    );
    p.ai.off.store(false, Ordering::SeqCst);
    p.client.text("now", "", None, SOON).await.unwrap();
    assert_eq!(p.stats.0.lock().unwrap().len(), 1);
    p.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn meeting_approval_follows_a_rename_but_never_a_replacement_host() {
    let first = paired().await;
    let second = paired().await;
    let mut renamed = first.pairing.clone();
    renamed.0.host_name = "My studio".into();
    let current = Arc::new(Mutex::new(Some(renamed)));
    let source = current.clone();
    let remote = RemoteAi::new(Arc::new(move || source.lock().unwrap().clone()));
    let notes = remote.for_pairing(first.pairing.0.clone());
    let turn = json!({"meeting_id": "m", "state_snapshot": {}, "new_segments": []});
    let result = notes
        .meeting("meeting_agent_turn", turn.clone(), SOON, None)
        .await
        .unwrap();
    assert_eq!(result["recorded_ops"][0]["kind"], "patch");

    // Both hosts advertised the same name. Neither a cached connection nor a
    // fresh one may be used for a new meeting request after replacement.
    *current.lock().unwrap() = Some(second.pairing.clone());
    let report = json!({"state_snapshot": {}, "segments": [], "request": "Risks"});
    for (op, body) in [
        ("meeting_agent_turn", turn),
        ("meeting_custom_report", report),
    ] {
        let err = notes.meeting(op, body, SOON, None).await.unwrap_err();
        assert!(err.to_string().contains("paired computer changed"));
    }
    assert!(notes.capabilities().await.is_err());
    assert!(second.host.connected_device_ids().is_empty());
    assert!(second.stats.0.lock().unwrap().is_empty());
    assert!(
        remote
            .for_pairing(second.pairing.0.clone())
            .capabilities()
            .await
            .is_ok()
    );
    *current.lock().unwrap() = None;
    assert!(!notes.paired());
    first.host.stop().await;
    second.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn meeting_status_and_cancellation_do_not_follow_a_new_pairing() {
    let host = paired().await;
    let replacement = paired().await;
    let original = host.pairing.clone();
    let changed = replacement.pairing.clone();
    let reads = AtomicUsize::new(0);
    let cancel = Arc::new(tokio::sync::Notify::new());
    let signal = cancel.clone();
    let remote = RemoteAi::new(Arc::new(move || {
        match reads.fetch_add(1, Ordering::SeqCst) {
            0 => Some(original.clone()), // start
            1 => Some(changed.clone()),  // status
            _ => {
                signal.notify_one(); // cancellation also checks the current pairing
                Some(changed.clone())
            }
        }
    }));
    let notes = remote.for_pairing(host.pairing.0.clone());
    let turn = json!({"meeting_id": "m", "state_snapshot": {}, "new_segments": []});
    let err = notes
        .meeting("meeting_agent_turn", turn, SOON, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("paired computer changed"));
    tokio::time::timeout(SOON, cancel.notified()).await.unwrap();
    assert!(replacement.host.connected_device_ids().is_empty());
    host.host.stop().await;
    replacement.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn meeting_passes_report_what_they_do_and_say_why_they_fail() {
    let p = paired().await;
    let ticks = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&ticks);
    let turn = json!({ "meeting_id": "m", "state_snapshot": {}, "new_segments": [] });
    let done = p
        .client
        .meeting(
            "meeting_agent_turn",
            turn,
            SOON,
            Some(Arc::new(move |tick| seen.lock().unwrap().push(tick))),
        )
        .await
        .unwrap();
    assert_eq!(done["recorded_ops"][0]["kind"], "patch");
    assert_eq!(ticks.lock().unwrap().len(), 1);
    let report = json!({ "state_snapshot": {}, "segments": [], "request": "Risks" });
    let failed = p
        .client
        .meeting("meeting_custom_report", report, SOON, None)
        .await;
    assert_eq!(failed.unwrap_err().to_string(), "The model is down.");
    let voice = |n: usize| p.client.speaker_embedding(&vec![0.1; n]).unwrap();
    assert_eq!(voice(16_000), Some(vec![0.6, 0.8]));
    assert_eq!(voice(10), None);
    p.host.stop().await;
}

fn device(id: &str) -> ow_remote::PairedDevice {
    ow_remote::PairedDevice {
        id: id.into(),
        name: id.into(),
        token_sha256: String::new(),
        paired_at: String::new(),
        last_seen: String::new(),
        via: String::new(),
        paired_name: None,
        record_owner_ids: Vec::new(),
    }
}

#[tokio::test]
async fn ask_cancellation_is_scoped_to_the_device_even_after_unsharing() {
    let ai = Arc::new(FakeAi::default());
    let host = Arc::new(HostAi::new(ai.clone(), "Studio"));
    let question = json!({"text":"wait", "ask_id":"shared-id"});
    let start = |id: &'static str| {
        let host = host.clone();
        let request = question.clone();
        tokio::spawn(async move {
            host.handle("agent_ask", &request, &[], &device(id))
                .await
                .unwrap()
        })
    };
    let first = start("one");
    tokio::time::timeout(SOON, ai.ask_started.notified())
        .await
        .unwrap();
    let second = start("two");
    tokio::time::timeout(SOON, ai.ask_started.notified())
        .await
        .unwrap();
    assert!(
        host.handle("agent_ask", &question, &[], &device("one"))
            .await
            .is_err()
    );
    ai.off.store(true, Ordering::SeqCst);
    let key = json!({"ask_id":"shared-id"});
    let cancel = async |id: &str| {
        host.handle("agent_ask_cancel", &key, &[], &device(id))
            .await
            .unwrap()["canceled"]
            .clone()
    };
    assert_eq!(cancel("other").await, false);
    for (id, task, left) in [("one", first, 1), ("two", second, 0)] {
        assert_eq!(cancel(id).await, true);
        let answer = tokio::time::timeout(SOON, task).await.unwrap().unwrap();
        assert_eq!(answer["stopped"], true);
        assert_eq!(answer["ask_id"], key["ask_id"]);
        assert_eq!(ai.running.load(Ordering::SeqCst), left);
        assert_eq!(cancel(id).await, false);
    }
}

#[tokio::test]
async fn host_enforces_the_question_deadline_for_a_stalled_provider() {
    let ai = Arc::new(FakeAi::default());
    let host = HostAi::new(ai.clone(), "Studio");
    let request = json!({"text":"wait", "timeout_s":1});
    let reply = tokio::time::timeout(
        SOON,
        host.handle("agent_ask", &request, &[], &device("one")),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply["ok"], false);
    assert!(reply["message"].as_str().unwrap().contains("too long"));
    assert_eq!(ai.running.load(Ordering::SeqCst), 0);
    assert!(!host.busy());
}

#[tokio::test]
async fn one_computer_cannot_see_or_send_another_ones_files() {
    let host = HostAi::new(Arc::new(FakeAi::default()), "Studio");
    let start = |shots: Value| json!({ "markdown": "words", "stage_only": true, "shots": shots });
    let sha = "a".repeat(64);
    let good = start(json!([{ "name": "one.png", "size": 20, "sha256": sha }]));
    let mine = device("mine");
    let job = host
        .handle("walkthrough_writeup_start", &good, &[], &mine)
        .await
        .unwrap();
    let ask = json!({ "job_id": job["job_id"] });
    let theirs = host
        .handle("walkthrough_writeup_status", &ask, &[], &device("other"))
        .await;
    assert!(matches!(theirs, Err(RemoteError::NotFound(_))));
    for (op, who) in [
        ("walkthrough_writeup_cancel", device("other")),
        ("meeting_agent_cancel", device("mine")),
    ] {
        let result = host.handle(op, &ask, &[], &who).await;
        assert!(matches!(result, Err(RemoteError::NotFound(_))));
    }
    for name in [
        "../one.png",
        "a/b.png",
        "CON.png",
        "one.exe",
        ".png",
        "a\\b.png",
    ] {
        let bad = start(json!([{ "name": name, "size": 20, "sha256": sha }]));
        let refused = host
            .handle("walkthrough_writeup_start", &bad, &[], &mine)
            .await;
        assert!(refused.is_err(), "{name} was accepted");
    }
    let mut put = ask.clone();
    put["name"] = json!("one.png");
    put["offset"] = json!(0);
    let damaged = host
        .handle(
            "walkthrough_writeup_put",
            &put,
            b"\x89PNG\r\n\x1a\nnot the same",
            &mine,
        )
        .await;
    assert!(damaged.unwrap_err().to_string().contains("damaged"));
}
