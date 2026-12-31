//! Opt-in native recognition test. Uses a WAV as the microphone and an isolated
//! profile and clipboard. Only the fresh-install test requires network access.
#[allow(dead_code)]
mod common;

use openwhisper_app_lib::controller::UiAppSettingsPatch;
use ow_audio::FakeAudioSource;
use ow_engine::{
    DevicePreference, EngineError, Transcript,
    backend::{BackendCapabilities, ProgressCallback, RuntimeInfo, TranscribeOptions},
    backend::{ModelLoadConfig, ParakeetBackend, SpeechBackend},
    native_preview::NativeStream,
};
use ow_platform::clipboard::ClipboardPort;
use std::{
    env,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

fn desktop_backend() -> ParakeetBackend {
    ParakeetBackend::isolated(env!("CARGO_BIN_EXE_openwhisper-tauri").into())
}

#[test]
#[ignore = "requires NeMo and Unified CPU runtimes, two GGUF models and a spoken WAV"]
fn switch_ggml_runtimes_without_restarting_the_app() {
    use ow_engine::EngineKind;
    let path = |key| PathBuf::from(env::var_os(key).unwrap());
    let pcm = ow_audio::wav::read_wav_as_16k_mono_f32(&path("OW_SPEECH_WAV")).unwrap();
    let expected = env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase();
    let backend = desktop_backend();
    let nemo = ModelLoadConfig {
        engine: EngineKind::ParakeetTdt,
        model_key: "parakeet-v3".into(),
        runtime_dir: path("OPENWHISPER_RUNTIME_DIR"),
        model_path: path("OW_PARAKEET_MODEL"),
        requested_device: DevicePreference::Cpu,
        ..Default::default()
    };
    let unified = ModelLoadConfig {
        engine: EngineKind::TranscribeCpp,
        model_key: "parakeet-unified-en".into(),
        runtime_dir: path("OW_TRANSCRIBE_DIR"),
        model_path: path("OW_UNIFIED_MODEL"),
        ..nemo.clone()
    };
    let mut generation = 0;
    for cfg in [nemo.clone(), unified, nemo] {
        let info = backend.load_model(cfg).unwrap();
        assert!(info.generation > generation);
        generation = info.generation;
        let result = backend
            .transcribe(&pcm, &TranscribeOptions::default(), None)
            .unwrap();
        assert!(result.text.to_lowercase().contains(&expected), "{result:?}");
    }
    backend.unload().unwrap();
}

#[test]
#[ignore = "requires the matching CPU runtime, Parakeet GGUF and a spoken WAV"]
fn native_cpu_dictation_to_history_and_clipboard() {
    native_dictation(
        &env::var("OW_MODEL_KEY").unwrap_or_else(|_| "parakeet-unified-en".into()),
        DevicePreference::Cpu,
        "cpu",
        false,
    );
}

#[test]
#[ignore = "requires a Vulkan GPU, transcribe.cpp runtime, matching GGUF and spoken WAV"]
fn native_vulkan_dictation_to_history_and_clipboard() {
    native_dictation(
        &env::var("OW_MODEL_KEY").unwrap_or_else(|_| "parakeet-unified-en".into()),
        DevicePreference::Vulkan,
        "vulkan",
        false,
    );
}

#[test]
#[ignore = "requires the matching CPU runtime, Unified GGUF and a spoken WAV"]
fn native_stream_cpu_reuses_complete_dictation() {
    native_dictation("parakeet-unified-en", DevicePreference::Cpu, "cpu", true);
}

#[test]
#[ignore = "requires Vulkan, transcribe.cpp runtime, Unified GGUF and a spoken WAV"]
fn native_stream_vulkan_reuses_complete_dictation() {
    native_dictation(
        "parakeet-unified-en",
        DevicePreference::Vulkan,
        "vulkan",
        true,
    );
}

// Count real whole-clip decodes. Correct final text alone would also pass
// if every native stream had failed and silently fallen back to the WAV.
struct CountedSpeech {
    backend: Arc<ParakeetBackend>,
    decodes: AtomicUsize,
    decoded_lengths: std::sync::Mutex<Vec<usize>>,
}

impl SpeechBackend for CountedSpeech {
    fn load_model(&self, cfg: ModelLoadConfig) -> Result<RuntimeInfo, EngineError> {
        self.backend.load_model(cfg)
    }
    fn unload(&self) -> Result<(), EngineError> {
        self.backend.unload()
    }
    fn runtime_info(&self) -> RuntimeInfo {
        self.backend.runtime_info()
    }
    fn capabilities(&self) -> BackendCapabilities {
        self.backend.capabilities()
    }
    fn open_stream(&self, generation: u64) -> Option<Box<dyn NativeStream>> {
        self.backend.open_stream(generation)
    }
    fn transcribe(
        &self,
        pcm: &[f32],
        opts: &TranscribeOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<Transcript, EngineError> {
        let result = self.backend.transcribe(pcm, opts, progress);
        self.decoded_lengths.lock().unwrap().push(pcm.len());
        self.decodes.fetch_add(1, Ordering::Release);
        result
    }
}

#[test]
#[ignore = "requires NeMo runtime, Nemotron 3.5 and a spoken WAV"]
fn nemotron_cpu_stream_previews_and_runs_final_decode() {
    native_dictation("nemotron-3.5", DevicePreference::Cpu, "cpu", true);
}

#[test]
#[ignore = "requires CUDA NeMo runtime, Nemotron 3.5 and a spoken WAV"]
fn nemotron_cuda_stream_previews_and_runs_final_decode() {
    native_dictation("nemotron-3.5", DevicePreference::Cuda, "cuda", true);
}

fn native_dictation(key: &str, device: DevicePreference, label: &str, live: bool) {
    check_dictation(key, load_backend(key, device), false, label, live);
}

fn load_backend(key: &str, device: DevicePreference) -> Arc<ParakeetBackend> {
    let path = |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let model = ow_core::catalog::find_speech_model(key).expect("unknown OW_MODEL_KEY");
    let backend = Arc::new(desktop_backend());
    backend
        .load_model(ModelLoadConfig {
            runtime_dir: path("OPENWHISPER_RUNTIME_DIR"),
            model_path: path("OW_PARAKEET_MODEL"),
            model_key: key.to_owned(),
            model_label: model.label.into(),
            engine: match model.backend {
                "nemotron" => ow_engine::EngineKind::Nemotron,
                "parakeet" => ow_engine::EngineKind::ParakeetTdt,
                _ => ow_engine::EngineKind::TranscribeCpp,
            },
            requested_device: device,
            ..Default::default()
        })
        .unwrap();
    backend
}

#[test]
#[ignore = "downloads the native runtime and pinned speech model into a temporary profile"]
fn install_and_dictate_on_cpu() {
    let key = env::var("OW_MODEL_KEY").unwrap_or_else(|_| "parakeet-110m-en".into());
    check_dictation(&key, Arc::new(desktop_backend()), true, "cpu", false);
}

fn install(h: &common::TestHarness, id: &str) {
    let result = h.controller.download_component(id, true);
    assert!(result.started, "{}", result.message);
    let deadline = Instant::now() + Duration::from_secs(900);
    loop {
        let events = h.emitter.events();
        if let Some((_, payload)) = events
            .iter()
            .rev()
            .find(|(event, data)| event == "download:progress" && data["id"] == id)
        {
            match payload["status"].as_str() {
                Some("installed") => return,
                Some("error") => panic!("Installation of {id} failed: {}", payload["message"]),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "Timed out installing {id}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn check_dictation(
    key: &str,
    backend: Arc<ParakeetBackend>,
    download: bool,
    device: &str,
    live: bool,
) {
    let path = |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let expected = env::var("OW_EXPECTED_PHRASE").expect("set OW_EXPECTED_PHRASE");
    assert!(!expected.trim().is_empty());
    let samples = ow_audio::wav::read_wav_as_16k_mono_f32(&path("OW_SPEECH_WAV")).unwrap();
    let samples = if live {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .try_init();
        assert!(backend.capabilities().native_streaming);
        assert!(!samples.is_empty());
        samples.repeat((31 * 16000usize).div_ceil(samples.len()))
    } else {
        samples
    };
    let sample_count = samples.len();
    let duration = Duration::from_secs_f64(sample_count as f64 / 16000.0);
    let counted = Arc::new(CountedSpeech {
        backend,
        decodes: AtomicUsize::new(0),
        decoded_lengths: Default::default(),
    });
    let h = common::with_input(
        vec![],
        false,
        FakeAudioSource::Samples {
            samples,
            sample_rate: 16000,
            channels: 1,
        },
        Some(counted.clone()),
    );
    if live {
        // Pace 100 ms of audio per block near real time. The fast unit-test
        // clock delivers 10x real time and can overwhelm a CPU's preview queue.
        h.audio.set_scripted_pacing(1600, Duration::from_millis(85));
    }
    if download {
        use ow_core::catalog::{component_id, find_speech_model};
        let model = find_speech_model(key).expect("unknown OW_MODEL_KEY");
        let runtime = if model.backend == "parakeet_unified" {
            component_id::ASR_TRANSCRIBE
        } else {
            component_id::ASR_NVIDIA_CPU
        };
        install(&h, runtime);
        install(&h, key);
    }
    let c = Arc::new(h.controller);
    c.update_settings(UiAppSettingsPatch {
        selected_model_id: Some(key.into()),
        compute_device: Some(device.into()),
        auto_paste: Some(false),
        copy_to_clipboard: Some(true),
        cleanup_enabled: Some(false),
        streaming_enabled: Some(live),
        echo_cancellation: Some(false),
        ..Default::default()
    })
    .unwrap();
    let status = c.get_runtime_status();
    assert!(status.ready, "{}", status.message);
    assert_eq!(status.loaded_model_id.as_deref(), Some(key));
    assert_eq!(status.device_active, device);
    // Drive both transitions through the desktop shortcut loop. Only the backend
    // receiving the simulated Windows virtual key and the audio source are fake.
    use ow_platform::hotkeys::{RawInputEvent, win32_vk_to_key_name};
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = runtime.enter();
    c.hotkey_runtime().start(Arc::clone(&c));
    let multiply = |at: f64| {
        for (pressed, offset) in [(true, 0.), (false, 0.05)] {
            let event = RawInputEvent::Key {
                key: win32_vk_to_key_name(0x6A).unwrap(),
                pressed,
                injected: false,
                extra_info: 0,
                timestamp_secs: at + offset,
            };
            assert!(h.hotkeys.inject_event(event).swallow);
        }
    };
    let wait = |state| {
        let deadline = Instant::now() + Duration::from_secs(45);
        while c.get_dictation_state() != state {
            assert!(Instant::now() < deadline, "Timed out waiting for {state:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    multiply(0.);
    wait(ow_core::DictationState::Recording);
    std::thread::sleep(duration + Duration::from_millis(100));
    if live {
        let updates: Vec<_> = h
            .emitter
            .events()
            .into_iter()
            .filter(|(name, _)| name == "dictation:preview")
            .collect();
        assert!(
            updates.len() >= 2,
            "expected multiple live revisions, got {updates:?}"
        );
        assert!(updates.iter().any(|(_, payload)| {
            payload["text"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .contains(&expected.to_lowercase())
        }));
        println!("Live preview delivered {} revisions", updates.len());
    }
    let stop = Instant::now();
    multiply(duration.as_secs_f64() + 1.);
    wait(ow_core::DictationState::Idle);
    println!("Stop to idle in {:?}", stop.elapsed());
    c.hotkey_runtime().stop(&c);
    let reuse = live
        && ow_core::catalog::find_speech_model(key)
            .unwrap()
            .stream_final;
    if !live && sample_count >= ow_engine::backend::MAX_WINDOW_SAMPLES {
        let lengths = counted.decoded_lengths.lock().unwrap();
        let total = lengths.iter().sum::<usize>();
        assert_eq!(
            total,
            sample_count + 8000,
            "Unexpected decode lengths {lengths:?}"
        );
    } else {
        assert_eq!(counted.decodes.load(Ordering::Relaxed), usize::from(!reuse));
    }
    let rows = c.query_history(Default::default()).unwrap();
    assert_eq!(rows.len(), 1);
    let entry = &rows[0];
    assert!(
        entry.text.to_lowercase().contains(&expected.to_lowercase()),
        "Unexpected recognition: {}",
        entry.text
    );

    let saved = PathBuf::from(rows[0].audio_path.as_ref().unwrap());
    let audio = ow_audio::wav::read_wav_as_16k_mono_f32(&saved).unwrap();
    assert!(audio.len() >= sample_count && audio.iter().any(|s| s.abs() > 0.001));
    println!("{key}: {}", entry.text);
    assert_eq!(h.clipboard.read_text().unwrap(), Some(entry.text.clone()));
    assert!(c.busy_reasons().is_empty());
}

#[test]
#[ignore = "requires NeMo runtime, Nemotron 3.5, a spoken WAV and the Python reference environment"]
fn nemotron_cpu_matches_python_stream_and_offline() {
    // Supply identical sample bytes to both runtimes, including silence
    // between utterances and a last push shorter than 750 ms.
    let path = |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let samples = ow_audio::wav::read_wav_as_16k_mono_f32(&path("OW_SPEECH_WAV")).unwrap();
    assert!(!samples.is_empty());
    let mut audio = samples.clone();
    audio.resize(audio.len() + 24_000, 0.);
    audio.extend(samples);
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("clip.f32"),
        audio
            .iter()
            .flat_map(|x| x.to_ne_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let output = std::process::Command::new(path("OW_QT_PYTHON"))
        .current_dir(path("OW_QT_SOURCE"))
        .env("OPENWHISPER_DATA_DIR", tmp.path())
        .env("HOME", tmp.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(r#"
import array, json, os
from pathlib import Path
from services.local_asr.nvidia import NvidiaRecognizer
from services.speech.streaming_transcriber import NativePreviewLedger
from transcriber.optional_backend import LocalSpeechBackend
import numpy as np

# Keep the Python app's window splitting, silence checks and text assembly.
# Only replace the subprocess hop so both paths use this exact native runtime.
class DirectBackend(LocalSpeechBackend):
    def _recognize(self, audio, language=None, phrases=()):
        return backend.transcribe(array.array('f', audio.tobytes()), language, phrases)

root = Path(os.environ['OPENWHISPER_DATA_DIR'])
audio = array.array('f', (root / 'clip.f32').read_bytes())
backend = NvidiaRecognizer(os.environ['OPENWHISPER_RUNTIME_DIR'], os.environ['OW_PARAKEET_MODEL'], 'cpu')
try:
    ledger, lines = NativePreviewLedger(), []
    for i in range(0, len(audio), 12000):
        events = backend.stream('live', audio[i:i+12000], 'auto', finish=i+12000 >= len(audio))
        lines.append(ledger.apply(events))
    reference = DirectBackend('nemotron', 'nemotron-3.5', 'cpu')
    lines.append(reference.decode_window(np.frombuffer(audio, dtype=np.float32), 'en'))
    (root / 'expected.json').write_text(json.dumps(lines), encoding='utf-8')
finally:
    backend.close()
"#).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<String> =
        serde_json::from_slice(&std::fs::read(tmp.path().join("expected.json")).unwrap()).unwrap();
    let backend = desktop_backend();
    let info = backend
        .load_model(ModelLoadConfig {
            engine: ow_engine::EngineKind::Nemotron,
            runtime_dir: path("OPENWHISPER_RUNTIME_DIR"),
            model_path: path("OW_PARAKEET_MODEL"),
            model_key: "nemotron-3.5".into(),
            model_label: "Nemotron".into(),
            requested_device: DevicePreference::Cpu,
            ..Default::default()
        })
        .unwrap();
    // Dropping an active stream must clear its decoder before the next recording.
    let mut discarded = backend.open_stream(info.generation).unwrap();
    discarded.push(audio[..12000].to_vec(), false).unwrap();
    drop(discarded);
    let mut live = backend.open_stream(info.generation).unwrap();
    let mut actual = Vec::new();
    let chunks = audio.chunks(12000);
    let count = chunks.len();
    for (i, chunk) in chunks.enumerate() {
        let finish = i + 1 == count;
        let result = live.push(chunk.to_vec(), finish).unwrap();
        assert_eq!(result.is_final, finish);
        assert!((result.received_ms - ((i + 1) * 12000).min(audio.len()) as i64 / 16).abs() <= 1);
        actual.push(result.display());
    }
    let offline = backend
        .transcribe(
            &audio,
            &TranscribeOptions {
                language: Some("en".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert!(actual.iter().any(|s| !s.is_empty()));
    assert_eq!(expected.len(), count + 1);
    for (i, (rust, python)) in actual.iter().zip(&expected).enumerate() {
        assert!(rust == python, "Different Nemotron preview at revision {i}");
    }
    assert!(
        offline.text.trim() == expected[count],
        "Different Nemotron offline result after {count} matching revisions"
    );
    println!("Matched {count} Nemotron revisions and the final decode");
}

/// Feed the same benchmark WAV as short microphone callbacks, without
/// opening a device, enabling the dashboard, or writing to a real profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires CPU speech runtime, Parakeet GGUF and a spoken WAV over 3 seconds"]
async fn native_meeting_preview_then_commit() {
    use ow_meeting::capture::{AudioChannel, AudioFrame};
    let wav = PathBuf::from(env::var_os("OW_SPEECH_WAV").unwrap());
    let expected = env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase();
    let key = env::var("OW_MODEL_KEY").unwrap_or_else(|_| "parakeet-unified-en".into());
    let pcm = ow_audio::wav::read_wav_as_16k_mono_f32(&wav).unwrap();
    assert!(pcm.len() > 48000 && !expected.trim().is_empty());
    let backend = load_backend(&key, DevicePreference::Cpu);
    let h = common::with_input(
        vec![],
        false,
        FakeAudioSource::Samples {
            samples: vec![],
            sample_rate: 16000,
            channels: 1,
        },
        Some(backend),
    );
    let c = Arc::new(h.controller);
    c.patch_core_settings(
        serde_json::json!({"meeting_end_redecode":false})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let meeting = c
        .start_meeting("Speech fixture".into(), false)
        .await
        .unwrap();
    let began = Instant::now();
    let mut first = None;
    for (n, block) in pcm.chunks(1600).enumerate() {
        let start_s = n as f64 / 10.0;
        let end_s = start_s + block.len() as f64 / 16000.0;
        tokio::time::sleep_until((began + Duration::from_secs_f64(end_s)).into()).await;
        assert!(h.meeting_audio.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: block.to_vec(),
            start_s,
            end_s
        }));
        if first.is_none()
            && h.emitter.events().iter().any(|(name, data)| {
                name == "meeting:captions"
                    && data["meetingId"] == meeting.id
                    && data["captions"][0]["channel"] == "mic"
                    && data["captions"][0]["text"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
            })
        {
            first = Some(began.elapsed());
        }
    }
    let saved = c.stop_meeting(&meeting.id).await.unwrap().unwrap();
    let words = saved
        .segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        words.to_lowercase().contains(&expected),
        "Expected phrase absent from saved turns"
    );
    let elapsed = first.expect("No native caption");
    assert!(
        elapsed < Duration::from_secs(3),
        "First caption came after the first complete block"
    );
    eprintln!(
        "First caption after {} ms, {} saved turns",
        elapsed.as_millis(),
        saved.segments.len()
    );
}

/// A local TLS host backed by the real model and a second desktop profile.
/// Keep the microphone, personal profile and system clipboard out of the test.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires Unified CPU runtime, GGUF and a spoken WAV"]
async fn remote_unified_cpu_reuses_complete_dictation() {
    use ow_remote::{RemoteHostConfig, RemoteHostServer, tls::HostIdentity};
    let counted = Arc::new(CountedSpeech {
        backend: load_backend("parakeet-unified-en", DevicePreference::Cpu),
        decodes: AtomicUsize::new(0),
        decoded_lengths: Default::default(),
    });
    let identity = HostIdentity::generate("OpenWhisper", "Test PC").unwrap();
    let config = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Test PC", identity);
    let host = RemoteHostServer::start(config, counted.clone())
        .await
        .unwrap();
    let code = "461835".to_owned();
    host.code_pairing()
        .open_with_code(code.clone(), Duration::from_secs(60));
    let wav = PathBuf::from(env::var_os("OW_SPEECH_WAV").unwrap());
    let expected = env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase();
    let speech = ow_audio::wav::read_wav_as_16k_mono_f32(&wav).unwrap();
    let samples = speech.repeat((31 * 16000usize).div_ceil(speech.len()));
    let length = samples.len();
    let h = common::with_input(
        vec![],
        false,
        FakeAudioSource::Samples {
            samples,
            sample_rate: 16000,
            channels: 1,
        },
        None,
    );
    h.audio.set_scripted_pacing(1600, Duration::from_millis(85));
    let c = Arc::new(h.controller);
    let paired = c
        .request_remote_pair(format!("127.0.0.1:{}", host.port()), None, Some(code), None)
        .await
        .unwrap();
    assert_eq!(paired.status, "paired");
    let settings = c
        .update_settings(UiAppSettingsPatch {
            selected_backend: Some("remote".into()),
            auto_paste: Some(false),
            cleanup_enabled: Some(false),
            streaming_enabled: Some(true),
            echo_cancellation: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(settings.remote_connected);
    assert!(c.get_runtime_status().live_preview_supported);
    let start = Instant::now();
    c.start_dictation().unwrap();
    let mut heard = None;
    while start.elapsed().as_secs_f64() < length as f64 / 16000. + 0.1 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if heard.is_none()
            && h.emitter.events().iter().any(|(name, payload)| {
                name == "dictation:preview"
                    && payload["text"]
                        .as_str()
                        .is_some_and(|t| t.to_lowercase().contains(&expected))
            })
        {
            heard = Some(start.elapsed());
        }
    }
    assert_eq!(host.update_status().active_recordings, 1);
    let stop = Instant::now();
    let result = c.stop_dictation().unwrap();
    eprintln!(
        "Remote speech heard after {heard:?}, stop to saved text {:?}",
        stop.elapsed()
    );
    assert!(heard.is_some());
    assert!(
        result
            .entry
            .unwrap()
            .raw_text
            .to_lowercase()
            .contains(&expected)
    );
    assert_eq!(
        counted.decodes.load(Ordering::Relaxed),
        0,
        "whole clip decoded again"
    );
    assert_eq!(c.query_history(Default::default()).unwrap().len(), 1);
    assert!(c.busy_reasons().is_empty());
    c.forget_remote_host().unwrap();
    host.stop().await;
}

/// Send identical chunks in both directions through Python's live peer.
/// Compare the visible revisions including a final empty flush.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires both RustyWhisper checkouts, Nemotron CPU runtime, GGUF and a spoken WAV"]
async fn remote_nemotron_matches_python_in_both_directions() {
    check_stream_peer("nemotron-3.5").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires both RustyWhisper checkouts, transcribe.cpp with bindings, GGUF and a spoken WAV"]
async fn remote_unified_matches_python_in_both_directions() {
    check_stream_peer("parakeet-unified-en").await;
}

async fn check_stream_peer(model: &str) {
    use ow_remote::{
        RemoteHostConfig, RemoteHostServer, RemoteSpeechBackend, client::RemoteClient,
        tls::HostIdentity,
    };
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let temp = tempfile::tempdir().unwrap();
    let wav = PathBuf::from(env::var_os("OW_SPEECH_WAV").unwrap());
    let mut samples = ow_audio::wav::read_wav_as_16k_mono_f32(&wav).unwrap();
    samples.truncate(16000 * 8);
    samples.resize(samples.len() + 24000, 0.);
    samples.extend_from_within(0..samples.len().min(64000));
    let bytes: Vec<_> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::write(temp.path().join("clip.f32"), bytes).unwrap();

    let backend = load_backend(model, DevicePreference::Cpu);
    let identity = HostIdentity::generate("OpenWhisper", "Test PC").unwrap();
    let config = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Test PC", identity);
    let host = RemoteHostServer::start(config, backend).await.unwrap();
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let mut peer = Command::new(env::var_os("OW_QT_PYTHON").unwrap())
        .current_dir(temp.path())
        .env("OPENWHISPER_DATA_DIR", temp.path())
        .env("HOME", temp.path())
        .env("PYTHONPATH", env::var_os("OW_QT_SOURCE").unwrap())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tools/parity/live_stream_peer.py"
        ))
        .arg(host.port().to_string())
        .arg(model)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(peer.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    host.stop().await;
    let offer: serde_json::Value = serde_json::from_str(&line).expect("Python host did not start");
    let port = offer["port"].as_u64().unwrap() as u16;
    let paired = RemoteClient::default()
        .pair_with_code(
            "127.0.0.1",
            port,
            offer["code"].as_str().unwrap(),
            "Test PC",
        )
        .await
        .unwrap();
    let token = paired.token.clone();
    let remote = RemoteSpeechBackend::new(paired.into_client_pairing("127.0.0.1", port), token);
    let generation = remote.connect().unwrap().generation;
    let mut stream = remote.open_stream(generation).unwrap();
    let mut lines = Vec::new();
    for batch in samples.chunks(12000) {
        lines.push(stream.push(batch.to_vec(), false).unwrap().display());
    }
    let flushed = stream.push(Vec::new(), true).unwrap();
    if model == "parakeet-unified-en" {
        assert_eq!(flushed.received_ms, (samples.len() / 16) as i64);
    }
    lines.push(flushed.display());
    remote.unload().unwrap();
    assert!(peer.wait().unwrap().success());
    let expected: Vec<String> =
        serde_json::from_slice(&std::fs::read(temp.path().join("lines.json")).unwrap()).unwrap();
    let phrase = env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase();
    assert!(
        lines
            .iter()
            .any(|line| line.to_lowercase().contains(&phrase))
    );
    assert_eq!(lines.len(), expected.len());
    for (i, (rust, python)) in lines.iter().zip(&expected).enumerate() {
        assert!(rust == python, "Different {model} preview at revision {i}");
    }
    println!(
        "Matched all {} revisions between the Rust and Python hosts",
        lines.len()
    );
}

/// Compare a stopped, partial window with OpenWhisper's actual fallback.
/// The full recognition is assumed empty here. The desktop test exercises
/// that decision and verifies there is no automatic delivery.
#[test]
#[ignore = "requires both checkouts, NeMo CPU runtime, Parakeet v3 GGUF and 8 seconds of speech"]
fn parakeet_window_fallback_matches_python() {
    use ow_engine::scheduler::SpeechScheduler;
    use ow_engine::streaming::StreamingPreviewMachine;
    use std::sync::Mutex;
    let root = tempfile::tempdir().unwrap();
    let path = |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let samples = ow_audio::wav::read_wav_as_16k_mono_f32(&path("OW_SPEECH_WAV")).unwrap();
    let clip = &samples[..128000];
    std::fs::write(
        root.path().join("audio.f32"),
        clip.iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let python = std::process::Command::new(path("OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR",root.path())
        .env("HOME",root.path())
        .env("PYTHONPATH",path("OW_QT_SOURCE"))
        .env("PYTHONDONTWRITEBYTECODE","1")
        .arg("-c").arg(r#"
from pathlib import Path
import array, json, os, queue
import numpy as np
from services.local_asr.nvidia import NvidiaRecognizer
from services.speech.streaming_transcriber import StreamingTranscriber, _WAKE
from transcriber.optional_backend import LocalSpeechBackend, SpeechDecoder

class Reference(LocalSpeechBackend):
    def _recognize(self, audio, language=None, phrases=()):
        return decoder.transcribe(array.array('f', audio.tobytes()), language, phrases)

decoder = NvidiaRecognizer(os.environ['OPENWHISPER_RUNTIME_DIR'], os.environ['OW_PARAKEET_MODEL'], 'cpu')
try:
    backend = Reference('parakeet', 'parakeet-v3', 'cpu')
    backend.model = SpeechDecoder(backend)
    preview = StreamingTranscriber(backend, chunk_duration_sec=3., overlap_sec=.75)
    preview.sample_rate = 16000
    preview.audio_queue = queue.Queue()
    preview.is_streaming = True
    lines = []
    preview.callback = lambda text, final: lines.append(text)
    # Drain two windows, then stop with the final two seconds still pending.
    for block in np.fromfile('audio.f32', dtype='<f4').reshape((-1,1600)):
        preview.feed_audio(block)
    preview.audio_queue.put_nowait(_WAKE)
    preview._worker_loop()
    stopped = preview.stop_streaming()
    assert len(lines) == 2 and stopped == lines[-1]
    lines.append(preview.finalize_preview())
    Path('words.json').write_text(json.dumps(lines), encoding='utf-8')
finally:
    decoder.close()
"#).output().unwrap();
    assert!(
        python.status.success(),
        "{}",
        String::from_utf8_lossy(&python.stderr)
    );
    let expected: Vec<String> =
        serde_json::from_slice(&std::fs::read(root.path().join("words.json")).unwrap()).unwrap();
    assert_eq!(expected.len(), 3);
    assert_ne!(
        expected[1], expected[2],
        "supply speech in the last two seconds"
    );
    let scheduler = SpeechScheduler::new(load_backend("parakeet-v3", DevicePreference::Cpu));
    let mut preview = StreamingPreviewMachine::new(Default::default());
    preview.start_recording("test");
    let mut actual = Vec::new();
    for pcm in clip.chunks(1600) {
        if let Some(window) = preview.push_audio("test", pcm) {
            let tx = scheduler
                .submit_preview("test", window.samples, Default::default())
                .wait()
                .unwrap();
            actual.push(
                preview
                    .on_window_decoded(window.session_id, &tx.text)
                    .unwrap()
                    .full_text,
            );
        }
    }
    assert_eq!(preview.stop_recording("test").text_so_far, actual[1]);
    actual.push(
        scheduler
            .finish_empty_preview(&Mutex::new(preview), "test", &Default::default())
            .unwrap(),
    );
    assert_eq!(actual.len(), expected.len());
    for (i, (rust, qt)) in actual.iter().zip(expected).enumerate() {
        assert!(rust == &qt, "different preview at window {i}");
    }
    println!("Both live previews and the recovered final two seconds matched Python");
}

#[test]
#[ignore = "requires both RustyWhisper checkouts, Parakeet v3 CPU runtime, GGUF and speech"]
fn incremental_parakeet_matches_python_and_full_file() {
    use ow_engine::backend::split_window_point;
    let path = |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    let key = "parakeet-v3";
    let source = ow_audio::wav::read_wav_as_16k_mono_f32(&path("OW_SPEECH_WAV")).unwrap();
    assert!(!source.is_empty());
    let samples = source.iter().copied().cycle().take(61 * 16000).collect();
    let counted = Arc::new(CountedSpeech {
        backend: load_backend(key, DevicePreference::Cpu),
        decodes: AtomicUsize::new(0),
        decoded_lengths: Default::default(),
    });
    let h = common::with_input(
        vec![],
        false,
        FakeAudioSource::Samples {
            samples,
            sample_rate: 16000,
            channels: 1,
        },
        Some(counted.clone()),
    );
    h.audio.set_scripted_pacing(3200, Duration::from_millis(4));
    let ctrl = &h.controller;
    ctrl.update_settings(UiAppSettingsPatch {
        selected_model_id: Some(key.into()),
        compute_device: Some("cpu".into()),
        auto_paste: Some(false),
        copy_to_clipboard: Some(true),
        streaming_enabled: Some(false),
        cleanup_enabled: Some(false),
        echo_cancellation: Some(false),
        ..Default::default()
    })
    .unwrap();
    ctrl.set_dictation_language("en");
    ctrl.start_dictation().unwrap();
    let deadline = Instant::now() + Duration::from_secs(70);
    while counted.decodes.load(Ordering::Acquire) < 2 {
        assert!(
            Instant::now() < deadline,
            "two early windows never finished"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        ctrl.get_dictation_state(),
        ow_core::DictationState::Recording
    );
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    let start = Instant::now();
    let entry = ctrl.stop_dictation().unwrap().entry.unwrap();
    let stop = start.elapsed();
    let saved = PathBuf::from(entry.audio_path.unwrap());
    let pcm = ow_audio::wav::read_wav_as_16k_mono_f32(&saved).unwrap();
    let first = split_window_point(&pcm);
    let second = split_window_point(&pcm[first..]);
    let remaining = pcm.len() - first - second;
    assert_eq!(
        counted.decoded_lengths.lock().unwrap().as_slice(),
        [first, second, remaining]
    );
    assert!(
        entry
            .raw_text
            .to_lowercase()
            .contains(&env::var("OW_EXPECTED_PHRASE").unwrap().to_lowercase())
    );
    let start = Instant::now();
    let full = counted
        .backend
        .transcribe(
            &pcm,
            &TranscribeOptions {
                language: Some("en".into()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(entry.raw_text, full.text);
    assert_eq!(h.clipboard.read_text().unwrap(), Some(entry.text));
    let root = tempfile::tempdir().unwrap();
    let python = std::process::Command::new(path("OW_QT_PYTHON"))
        .current_dir(root.path())
        .env("OPENWHISPER_DATA_DIR",root.path())
        .env("HOME",root.path())
        .env("PYTHONPATH",path("OW_QT_SOURCE"))
        .env("PYTHONDONTWRITEBYTECODE","1")
        .arg("-c").arg(r#"
from pathlib import Path
import array, os, sys
from services.local_asr.nvidia import NvidiaRecognizer
from transcriber.optional_backend import LocalSpeechBackend

class Reference(LocalSpeechBackend):
    def is_available(self):
        return True
    def _recognize(self, audio, language=None, phrases=()):
        return decoder.transcribe(array.array('f', audio.tobytes()), 'en', phrases)

decoder = NvidiaRecognizer(os.environ['OPENWHISPER_RUNTIME_DIR'], os.environ['OW_PARAKEET_MODEL'], 'cpu')
try:
    backend = Reference('parakeet', 'parakeet-v3', 'cpu')
    Path('result.txt').write_text(backend.transcribe(sys.argv[1]), encoding='utf-8')
finally:
    decoder.close()
"#).arg(&saved).output().unwrap();
    assert!(
        python.status.success(),
        "{}",
        String::from_utf8_lossy(&python.stderr)
    );
    assert_eq!(
        entry.raw_text,
        std::fs::read_to_string(root.path().join("result.txt")).unwrap()
    );
    println!(
        "Matched Python and full Rust decode. Before Stop {:.1}s, after Stop {:.1}s. Stop to result {stop:?}, full Rust decode {elapsed:?}.",
        (first + second) as f64 / 16000.,
        remaining as f64 / 16000.
    );
}
