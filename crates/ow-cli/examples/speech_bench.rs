//! Release runner for tools/perf/compare_speech.py. One fresh worker per process.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use ow_audio::media::{DecodeMode, decode_media};
use ow_engine::backend::{ModelLoadConfig, ParakeetBackend, SpeechBackend, TranscribeOptions};
use ow_engine::scheduler::{SpeechJob, SpeechLane, SpeechScheduler};
use ow_engine::{DevicePreference, EngineKind};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Trial {
    key: String,
    device: DevicePreference,
    runtime: PathBuf,
    model: PathBuf,
    files: Vec<PathBuf>,
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

fn transcribe(scheduler: &SpeechScheduler, path: &Path) -> Result<serde_json::Value, String> {
    let mut parts = Vec::new();
    let mut lengths = Vec::new();
    let start = Instant::now();
    decode_media(
        path,
        None,
        DecodeMode::SpeechWindows,
        || false,
        |window| {
            lengths.push(window.samples.len());
            let result = scheduler
                .submit(SpeechJob {
                    lane: SpeechLane::FileUpload,
                    pcm_16k: window.samples,
                    options: TranscribeOptions {
                        language: Some("en".into()),
                        ..Default::default()
                    },
                    progress_cb: None,
                    coalesce_key: None,
                })
                .wait()
                .map_err(|err| err.to_string())?;
            parts.push(result.text);
            Ok(())
        },
    )?;
    let text = ow_engine::join_texts(&parts);
    let ms = elapsed_ms(start);
    Ok(json!({"ms":ms, "text":text, "samples": lengths}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("Build speech_bench with --release".into());
    }
    let trial: Trial = serde_json::from_reader(io::stdin().lock())?;
    let model = ow_core::catalog::find_speech_model(&trial.key).ok_or("unknown model")?;
    let config = ModelLoadConfig {
        engine: match model.backend {
            "parakeet" => EngineKind::ParakeetTdt,
            "nemotron" => EngineKind::Nemotron,
            "parakeet_unified" => EngineKind::TranscribeCpp,
            _ => return Err("unsupported speech model".into()),
        },
        model_key: trial.key,
        model_label: model.label.into(),
        runtime_dir: trial.runtime,
        model_path: trial.model,
        requested_device: trial.device,
        default_language: "en".into(),
        ..Default::default()
    };
    let start = Instant::now();
    let backend = Arc::new(ParakeetBackend::new());
    let scheduler = SpeechScheduler::new(backend.clone());
    let info = backend.load_model(config)?;
    let load_ms = elapsed_ms(start);
    let device = info.active_device.ok_or("missing active device")?.label();
    if device != trial.device.as_str() || info.cpu_fallback_note.is_some() {
        return Err("unexpected device or fallback".into());
    }
    let rows = trial
        .files
        .iter()
        .map(|path| transcribe(&scheduler, path))
        .collect::<Result<Vec<_>, _>>()?;
    println!(
        "{}",
        json!({"device":device, "load_ms":load_ms, "rows":rows})
    );
    Ok(())
}
