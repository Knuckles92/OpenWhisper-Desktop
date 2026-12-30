//! `--workflow-smoke [N] [--out <report.json>]` synthetic end-to-end dictation pipeline check.
//!
//! Runs `N` deterministic dictation cycles inside an isolated temporary folder using:
//! - `FakeAudioBackend` + `AudioRecorder` (capture -> WAV + journal)
//! - `FakeSpeechBackend` + `SpeechScheduler` (lease -> decode -> cancel/restart)
//! - `Database` + `HistoryRepository` + `StatsRepository` (persistence + reopen check)
//! - `AutoPasteEngine<FakeClipboard, FakeSyntheticKeys>` (paste + ownership-verified restore)
//! - `RecordingJournal` recovery + `.owbackup` backup/restore check
//!
//! Emits structured JSON timing metrics compatible with `tools/perf/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_audio::{
    AudioRecorder, FakeAudioBackend, JournalConfig, PostRollConfig, RecorderCallbacks,
    RecorderConfig, RecordingJournal, TARGET_SAMPLE_RATE_HZ, read_wav_as_16k_mono_f32,
    recover_recordings,
};
use ow_core::{AppIdentity, AppInfo, AppSettings};
use ow_db::{
    BackupCreateOptions, Database, HistoryRepository, NewHistoryEntry, StatRecordInput,
    StatsFilter, StatsRepository, apply_staged_restore, create_backup, previous_data_dir,
    stage_restore,
};
use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend, TranscribeOptions};
use ow_engine::scheduler::{ClaimGates, SpeechJob, SpeechLane, SpeechScheduler};
use ow_engine::{DevicePreference, EngineError, Transcript};
use ow_platform::autopaste::{
    AutoPasteConfig, AutoPasteEngine, FakeSyntheticKeys, RecordedKeyAction,
};
use ow_platform::clipboard::{ClipboardPort, FakeClipboard, RestoreOutcome};
use ow_platform::focus::{AppCategory, AppKind, AppSurface, FocusSnapshot};
use serde_json::{Value, json};
use tempfile::TempDir;

const WORKFLOW_SMOKE_USAGE: &str = "\
Usage: openwhisper-cli --workflow-smoke [N] [--out <report.json>]
       openwhisper-cli --workflow-smoke <report.json>

Run N synthetic end-to-end dictation cycles (default: 5, max: 1000) in an isolated
temporary directory and print structured JSON timing metrics.
";

const DEFAULT_REPEATS: usize = 5;
const MAX_REPEATS: usize = 1_000;
const FIXTURE_TEXT: &str = "synthetic workflow smoke transcript";

/// Parsed arguments for `--workflow-smoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSmokeArgs {
    pub repeats: usize,
    pub out_path: Option<PathBuf>,
}

/// Parse arguments after `--workflow-smoke`.
pub fn parse_workflow_smoke_args(args: &[String]) -> Result<Option<WorkflowSmokeArgs>, String> {
    let mut repeats: Option<usize> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--out" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--out requires a file path".to_owned());
                };
                out_path = Some(PathBuf::from(val));
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unrecognized option: {arg}"));
            }
            arg => {
                if repeats.is_none()
                    && let Ok(n) = arg.parse::<usize>()
                {
                    if n == 0 || n > MAX_REPEATS {
                        return Err(format!(
                            "repeat count must be between 1 and {MAX_REPEATS} (got {n})"
                        ));
                    }
                    repeats = Some(n);
                    i += 1;
                    continue;
                }
                if out_path.is_none() && (arg.ends_with(".json") || arg.contains(['/', '\\'])) {
                    out_path = Some(PathBuf::from(arg));
                    i += 1;
                    continue;
                }
                return Err(format!(
                    "expected a positive integer repeat count (1..={MAX_REPEATS}) or JSON output path, got '{arg}'"
                ));
            }
        }
    }

    Ok(Some(WorkflowSmokeArgs {
        repeats: repeats.unwrap_or(DEFAULT_REPEATS),
        out_path,
    }))
}

/// Execute the `--workflow-smoke` CLI command.
pub fn run_workflow_smoke_command(args: &[String]) -> i32 {
    let parsed = match parse_workflow_smoke_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{WORKFLOW_SMOKE_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli --workflow-smoke: error: {msg}\n\n{WORKFLOW_SMOKE_USAGE}");
            return 2;
        }
    };

    match run_workflow_smoke(parsed.repeats) {
        Ok(report) => {
            let pretty = serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned());
            println!("{pretty}");
            if let Some(ref out) = parsed.out_path {
                if let Some(parent) = out.parent()
                    && !parent.as_os_str().is_empty()
                    && let Err(e) = fs::create_dir_all(parent)
                {
                    eprintln!(
                        "openwhisper-cli --workflow-smoke: could not create {}: {e}",
                        parent.display()
                    );
                    return 1;
                }
                if let Err(e) = fs::write(out, format!("{pretty}\n")) {
                    eprintln!(
                        "openwhisper-cli --workflow-smoke: could not write {}: {e}",
                        out.display()
                    );
                    return 1;
                }
            }
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli --workflow-smoke: failed: {err}");
            1
        }
    }
}

/// Detailed output from [`run_workflow_smoke_detailed`], exposing both the JSON report
/// and raw per-cycle timing arrays for `perf-bench`.
#[derive(Debug, Clone)]
pub struct WorkflowSmokeResult {
    pub report: Value,
    pub stop_to_result_ms: Vec<f64>,
    pub key_to_text_ms: Vec<f64>,
    pub stop_to_result_p50_ms: f64,
    pub stop_to_result_p95_ms: f64,
    pub key_to_text_p50_ms: f64,
    pub key_to_text_p95_ms: f64,
    pub cancel_ms: f64,
    pub restart_ms: f64,
    pub peak_rss_mb: Option<f64>,
}

/// Run `repeats` synthetic dictation cycles + cancel/restart + persistence/recovery checks.
pub fn run_workflow_smoke(repeats: usize) -> Result<Value, String> {
    run_workflow_smoke_detailed(repeats).map(|res| res.report)
}

/// Run `repeats` synthetic dictation cycles and return both the JSON report and raw sample arrays.
pub fn run_workflow_smoke_detailed(repeats: usize) -> Result<WorkflowSmokeResult, String> {
    if repeats == 0 || repeats > MAX_REPEATS {
        return Err(format!("repeats must be between 1 and {MAX_REPEATS}"));
    }

    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let root = tmp.path();

    let start_total = Instant::now();

    // 1. Initialize fake speech backend & scheduler.
    let speech = Arc::new(FakeSpeechBackend::new());
    speech
        .load_model(ModelLoadConfig {
            requested_device: DevicePreference::Cpu,
            model_key: "fixture".to_owned(),
            model_label: "Synthetic fixture".to_owned(),
            ..ModelLoadConfig::default()
        })
        .map_err(|e| format!("fake speech load failed: {e}"))?;
    speech.set_responder(|samples, _opts| {
        Ok(Transcript {
            text: FIXTURE_TEXT.to_owned(),
            words: Vec::new(),
            segments: Vec::new(),
            audio_processed_s: samples.len() as f64 / f64::from(TARGET_SAMPLE_RATE_HZ),
        })
    });
    let scheduler = SpeechScheduler::new(Arc::clone(&speech) as Arc<dyn SpeechBackend>);
    let fixture_ready_s = start_total.elapsed().as_secs_f64();

    // 2. Open isolated temp SQLite database + repos.
    let db_path = root.join("smoke.db");
    let db = Database::open(&db_path).map_err(|e| format!("open db: {e}"))?;
    let history = HistoryRepository::new(db.clone());
    let stats = StatsRepository::new(db.clone());

    // 3. Configure fake auto-paste engine targeting a simulated editor window.
    let clipboard = FakeClipboard::with_text("user prior clipboard");
    let keys = FakeSyntheticKeys::new();
    let mut autopaste = AutoPasteEngine::new(
        clipboard,
        keys,
        AutoPasteConfig {
            restore_clipboard: true,
            restore_delay: Duration::ZERO,
            ..AutoPasteConfig::default()
        },
    );
    let focus = FocusSnapshot {
        process_name: "notepad.exe".to_owned(),
        app_id: "notepad.exe".to_owned(),
        app_name: "Notepad".to_owned(),
        window_title: "Untitled - Notepad".to_owned(),
        app_kind: AppKind::Editor,
        category: AppCategory::Work,
        surface: AppSurface::Text,
        ..FocusSnapshot::default()
    };

    // Synthetic 0.25 s 440 Hz tone at 16 kHz mono.
    let sample_count = (TARGET_SAMPLE_RATE_HZ / 4) as usize;
    let tone_f32: Vec<f32> = (0..sample_count)
        .map(|i| {
            let t = i as f64 / f64::from(TARGET_SAMPLE_RATE_HZ);
            (2.0 * std::f64::consts::PI * 440.0 * t).sin() as f32 * 0.2
        })
        .collect();

    // 4. Run N synthetic dictation cycles (capture -> WAV -> transcribe -> DB + stats -> auto-paste).
    let mut stop_to_result_s = Vec::with_capacity(repeats);
    let mut key_to_text_ms = Vec::with_capacity(repeats);

    for run_idx in 0..repeats {
        let (audio_backend, injector) = FakeAudioBackend::manual(TARGET_SAMPLE_RATE_HZ, 1);
        let wav_path = root.join(format!("cycle_{run_idx}.wav"));
        let mut rec_cfg = RecorderConfig::new(&wav_path);
        rec_cfg.end_padding_ms = 0;
        rec_cfg.post_roll = PostRollConfig {
            max_ms: 0,
            adaptive: false,
            ..PostRollConfig::default()
        };

        let captured = Arc::new((Mutex::new(0usize), Condvar::new()));
        let captured_cb = Arc::clone(&captured);
        let mut recorder =
            AudioRecorder::new(audio_backend, rec_cfg).with_callbacks(RecorderCallbacks {
                on_pcm_16k: Some(Arc::new(move |chunk: &[f32]| {
                    let (lock, cv) = &*captured_cb;
                    let mut count = lock.lock().expect("smoke capture count lock");
                    *count += chunk.len();
                    cv.notify_all();
                })),
                ..RecorderCallbacks::default()
            });
        recorder
            .start()
            .map_err(|e| format!("cycle {run_idx} recorder start: {e}"))?;
        if !injector.push_frames(tone_f32.clone()) {
            return Err(format!("cycle {run_idx} failed to inject audio frames"));
        }
        {
            let (lock, cv) = &*captured;
            let guard = lock.lock().expect("smoke capture wait lock");
            let (guard, _) = cv
                .wait_timeout_while(guard, Duration::from_secs(2), |count| *count < sample_count)
                .expect("smoke capture condvar wait");
            if *guard == 0 {
                return Err(format!(
                    "cycle {run_idx} timed out waiting for synthetic audio frames"
                ));
            }
        }

        let stop_started = Instant::now();
        let rec_result = recorder
            .stop_and_finalize(Some(&wav_path))
            .map_err(|e| format!("cycle {run_idx} recorder stop: {e}"))?;
        let finalized_wav = rec_result
            .wav_path
            .as_ref()
            .ok_or_else(|| format!("cycle {run_idx} produced no WAV file"))?;

        let pcm_16k = read_wav_as_16k_mono_f32(finalized_wav)
            .map_err(|e| format!("cycle {run_idx} read WAV: {e}"))?;
        if pcm_16k.is_empty() {
            return Err(format!("cycle {run_idx} finalized WAV was empty"));
        }

        let lease = scheduler
            .try_acquire_lease(
                SpeechLane::Dictation,
                format!("smoke-cycle-{run_idx}"),
                ClaimGates::default(),
            )
            .map_err(|e| format!("cycle {run_idx} lease failed: {e}"))?;

        let job = scheduler.submit(SpeechJob {
            lane: SpeechLane::Dictation,
            pcm_16k,
            options: TranscribeOptions {
                cancel: lease.cancel_token(),
                ..TranscribeOptions::default()
            },
            coalesce_key: None,
            progress_cb: None,
        });
        let transcript = job
            .wait()
            .map_err(|e| format!("cycle {run_idx} decode failed: {e}"))?;
        if transcript.text != FIXTURE_TEXT {
            return Err(format!(
                "cycle {run_idx} unexpected transcript '{}'",
                transcript.text
            ));
        }

        let stop_elapsed_s = stop_started.elapsed().as_secs_f64();
        stop_to_result_s.push(stop_elapsed_s);

        let entry_id = format!("smoke-entry-{run_idx}");
        let duration_ms = (rec_result.duration_secs * 1000.0).round() as i64;
        history
            .insert(NewHistoryEntry {
                id: Some(entry_id.clone()),
                raw_text: transcript.text.clone(),
                cleaned_text: Some(transcript.text.clone()),
                source: Some("workflow_smoke".to_owned()),
                duration_ms: Some(duration_ms.max(1)),
                engine: Some("fake".to_owned()),
                model: Some("fixture".to_owned()),
                audio_path: Some(finalized_wav.to_string_lossy().into_owned()),
                ..NewHistoryEntry::default()
            })
            .map_err(|e| format!("cycle {run_idx} history insert: {e}"))?;

        let words = transcript.text.split_whitespace().count() as i64;
        stats
            .record(StatRecordInput {
                entry_id: Some(entry_id),
                entry_kind: "dictation".to_owned(),
                word_count: words,
                final_word_count: words,
                char_count: transcript.text.chars().count() as i64,
                duration_ms: duration_ms.max(1),
                app_name: Some(focus.app_name.clone()),
                ..StatRecordInput::default()
            })
            .map_err(|e| format!("cycle {run_idx} stats record: {e}"))?;

        autopaste.keys().clear_actions();
        let paste_out = autopaste
            .paste_and_restore_with_delay(&transcript.text, None, Some(&focus), |_| {})
            .map_err(|e| format!("cycle {run_idx} autopaste: {e}"))?;
        if !paste_out.paste.pasted || paste_out.paste.delivered_text != FIXTURE_TEXT {
            return Err(format!("cycle {run_idx} autopaste did not deliver text"));
        }
        if paste_out.restore != Some(RestoreOutcome::Restored) {
            return Err(format!(
                "cycle {run_idx} clipboard did not restore: {:?}",
                paste_out.restore
            ));
        }
        if autopaste.keys().actions() != vec![RecordedKeyAction::Paste] {
            return Err(format!("cycle {run_idx} unexpected synthetic key actions"));
        }
        if autopaste
            .clipboard()
            .port()
            .read_text()
            .map_err(|e| e.to_string())?
            .as_deref()
            != Some("user prior clipboard")
        {
            return Err(format!("cycle {run_idx} prior clipboard text changed"));
        }

        key_to_text_ms.push(stop_started.elapsed().as_secs_f64() * 1000.0);

        let _ = lease.settle();
        lease.release();
        recorder
            .discard_journal()
            .map_err(|e| format!("cycle {run_idx} discard journal: {e}"))?;
    }

    // 5. Cancel & restart behavior check.
    speech.set_latency(Duration::from_millis(80));
    let cancel_lease = scheduler
        .try_acquire_lease(SpeechLane::Dictation, "smoke-cancel", ClaimGates::default())
        .map_err(|e| format!("cancel lease: {e}"))?;
    let cancel_job = scheduler.submit(SpeechJob {
        lane: SpeechLane::Dictation,
        pcm_16k: tone_f32.clone(),
        options: TranscribeOptions {
            cancel: cancel_lease.cancel_token(),
            ..TranscribeOptions::default()
        },
        coalesce_key: None,
        progress_cb: None,
    });
    let cancel_started = Instant::now();
    cancel_lease.cancel();
    cancel_job.cancel();
    let cancel_outcome = cancel_job.wait();
    let cancel_s = cancel_started.elapsed().as_secs_f64();
    if !matches!(cancel_outcome, Err(EngineError::Canceled)) {
        return Err(format!(
            "expected canceled job to return EngineError::Canceled, got {cancel_outcome:?}"
        ));
    }
    cancel_lease.release();

    // Restart immediately with zero latency and confirm clean delivery.
    speech.set_latency(Duration::ZERO);
    let restart_started = Instant::now();
    let restart_lease = scheduler
        .try_acquire_lease(
            SpeechLane::Dictation,
            "smoke-restart",
            ClaimGates::default(),
        )
        .map_err(|e| format!("restart lease: {e}"))?;
    let restart_job = scheduler.submit(SpeechJob {
        lane: SpeechLane::Dictation,
        pcm_16k: tone_f32,
        options: TranscribeOptions {
            cancel: restart_lease.cancel_token(),
            ..TranscribeOptions::default()
        },
        coalesce_key: None,
        progress_cb: None,
    });
    let restart_transcript = restart_job
        .wait()
        .map_err(|e| format!("restart decode: {e}"))?;
    let restart_s = restart_started.elapsed().as_secs_f64();
    if restart_transcript.text != FIXTURE_TEXT {
        return Err("restart decode produced unexpected text".to_owned());
    }
    restart_lease.release();

    // Verify stats summary & persistence across DB reopen.
    let summary = stats
        .summary(&StatsFilter::default(), Utc::now().date_naive(), 5)
        .map_err(|e| format!("stats summary: {e}"))?;
    if summary.total_entries < repeats as i64 {
        return Err(format!(
            "expected at least {repeats} stats entries, got {}",
            summary.total_entries
        ));
    }
    db.close().map_err(|e| format!("close db: {e}"))?;

    let reopened = Database::open(&db_path).map_err(|e| format!("reopen db: {e}"))?;
    let reopened_entry = HistoryRepository::new(reopened.clone())
        .get("smoke-entry-0")
        .map_err(|e| format!("reopen get: {e}"))?;
    reopened
        .close()
        .map_err(|e| format!("close reopened: {e}"))?;
    if reopened_entry.is_none_or(|e| e.raw_text != FIXTURE_TEXT) {
        return Err("history did not survive database reopen".to_owned());
    }

    // 6. Recording journal recovery + portable backup/restore verification.
    let recovery_checks = check_data_recovery(root)?;

    let cleanup_started = Instant::now();
    drop(scheduler);
    drop(speech);
    let cleanup_s = cleanup_started.elapsed().as_secs_f64();

    let stop_p50_s = median(&stop_to_result_s);
    let stop_p95_s = percentile(&stop_to_result_s, 95.0);
    let stop_p50_ms = stop_p50_s * 1000.0;
    let stop_p95_ms = stop_p95_s * 1000.0;
    let k2t_p50_ms = median(&key_to_text_ms);
    let k2t_p95_ms = percentile(&key_to_text_ms, 95.0);
    let cancel_ms = cancel_s * 1000.0;
    let restart_ms = restart_s * 1000.0;
    let peak_rss_mb = sample_peak_rss_mb();

    let report = json!({
        "schema": 2,
        "kind": "synthetic_service_lifecycle",
        "product": AppInfo::current().name,
        "version": AppInfo::current().version,
        "repeats": repeats,
        "passed": true,
        "metrics": {
            "fixture_ready_s": fixture_ready_s,
            "stop_to_result_p50_s": stop_p50_s,
            "stop_to_result_p95_s": stop_p95_s,
            "stop_to_result_p50_ms": stop_p50_ms,
            "stop_to_result_p95_ms": stop_p95_ms,
            "key_to_text_p50_ms": k2t_p50_ms,
            "key_to_text_p95_ms": k2t_p95_ms,
            "cancel_s": cancel_s,
            "cancel_ms": cancel_ms,
            "restart_s": restart_s,
            "restart_ms": restart_ms,
            "cleanup_s": cleanup_s,
            "cleanup_ms": cleanup_s * 1000.0,
            "peak_rss_mb": peak_rss_mb,
        },
        "checks": {
            "dictation_cycles": repeats,
            "cancel_and_restart": true,
            "autopaste_and_clipboard_restore": true,
            "db_reopen_persistence": true,
            "recording_recovery": recovery_checks.0,
            "backup_restore": recovery_checks.1,
            "previous_data_preserved": recovery_checks.2,
        },
        "limitations": [
            "FakeAudioBackend and FakeSpeechBackend; no physical microphone or native inference",
            "FakeClipboard and FakeSyntheticKeys; no OS window focus or keystroke injection",
            "Service and database restart in isolated temp dir; not full GUI process restart",
        ],
    });

    Ok(WorkflowSmokeResult {
        report,
        stop_to_result_ms: stop_to_result_s.into_iter().map(|s| s * 1000.0).collect(),
        key_to_text_ms,
        stop_to_result_p50_ms: stop_p50_ms,
        stop_to_result_p95_ms: stop_p95_ms,
        key_to_text_p50_ms: k2t_p50_ms,
        key_to_text_p95_ms: k2t_p95_ms,
        cancel_ms,
        restart_ms,
        peak_rss_mb,
    })
}

fn check_data_recovery(root: &Path) -> Result<(bool, bool, bool), String> {
    let id = AppIdentity::openwhisper();
    let source = root.join("recovery-source");
    let target = root.join("recovery-target");
    fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;

    // Write an unfinalized recording journal and verify recovery produces one WAV.
    let pcm_i16 = vec![1_000_i16; TARGET_SAMPLE_RATE_HZ as usize / 4];
    let output_wav = source.join("recorded_audio.wav");
    {
        let mut journal =
            RecordingJournal::start(JournalConfig::for_output_file(&output_wav), None)
                .map_err(|e| format!("open journal: {e}"))?;
        if !journal.append_i16(&pcm_i16) {
            return Err("append journal failed".to_owned());
        }
        if !journal.finish(None) {
            return Err("journal finish timed out".to_owned());
        }
        // Deliberately drop without discard to simulate crash recovery.
    }

    let recordings_dir = source.join("recordings");
    let recovered = recover_recordings(&output_wav, &recordings_dir, None)
        .map_err(|e| format!("recover recordings: {e}"))?;
    if recovered.len() != 1 {
        return Err(format!(
            "expected exactly 1 recovered recording, got {}",
            recovered.len()
        ));
    }
    let second = recover_recordings(&output_wav, &recordings_dir, None)
        .map_err(|e| format!("second recovery: {e}"))?;
    if !second.is_empty() {
        return Err("recording recovery duplicated an already-recovered session".to_owned());
    }

    // Create a portable .owbackup from source and restore it over target.
    fs::write(
        source.join(id.settings_file),
        AppSettings::default()
            .to_json_string_pretty()
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let src_db = Database::open(source.join(id.database_file)).map_err(|e| e.to_string())?;
    HistoryRepository::new(src_db.clone())
        .insert(NewHistoryEntry {
            id: Some("recoverable-1".to_owned()),
            raw_text: "backup smoke fixture".to_owned(),
            audio_path: recovered[0]
                .wav_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned),
            ..NewHistoryEntry::default()
        })
        .map_err(|e| e.to_string())?;
    src_db.close().map_err(|e| e.to_string())?;

    let backup_file = root.join(format!("smoke{}", id.backup_extension));
    create_backup(
        &backup_file,
        &BackupCreateOptions {
            data_root: source,
            include_recordings: true,
            app_version: AppInfo::current().version,
            external: Vec::new(),
            database: None,
            cancel: None,
            identity: id,
        },
    )
    .map_err(|e| format!("create smoke backup: {e}"))?;

    let prior_settings = r#"{"before_restore":true}"#;
    fs::write(target.join(id.settings_file), prior_settings).map_err(|e| e.to_string())?;

    stage_restore(&backup_file, &target).map_err(|e| format!("stage smoke restore: {e}"))?;
    let applied = apply_staged_restore(&target).map_err(|e| format!("apply smoke restore: {e}"))?;
    if applied.is_none() {
        return Err("staged smoke restore was not applied".to_owned());
    }

    let restored_db = Database::open(target.join(id.database_file)).map_err(|e| e.to_string())?;
    let row = HistoryRepository::new(restored_db.clone())
        .get("recoverable-1")
        .map_err(|e| e.to_string())?;
    restored_db.close().map_err(|e| e.to_string())?;
    if row.is_none_or(|r| r.raw_text != "backup smoke fixture") {
        return Err("restored smoke history entry missing".to_owned());
    }

    let prev = previous_data_dir(&target)
        .map_err(|e| format!("previous_data_dir: {e}"))?
        .ok_or_else(|| "previous_data_dir missing".to_owned())?;
    let preserved = fs::read_to_string(prev.join(id.settings_file))
        .map_err(|e| format!("read preserved settings: {e}"))?;
    if preserved != prior_settings {
        return Err("previous user settings were not preserved during restore".to_owned());
    }

    Ok((true, true, true))
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

fn percentile(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (q / 100.0) * (sorted.len() - 1) as f64;
    let below = rank.floor() as usize;
    let above = (below + 1).min(sorted.len() - 1);
    let frac = rank - below as f64;
    sorted[below] + (sorted[above] - sorted[below]) * frac
}

/// Parse peak resident set size in MiB from Linux `/proc/self/status` contents
/// (prefers `VmHWM:`, falls back to `VmRSS:`).
#[must_use]
pub fn parse_proc_status_peak_rss_mb(content: &str) -> Option<f64> {
    let mut vm_rss_kb: Option<f64> = None;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:")
            && let Some(kb) = parse_kb_field(rest)
        {
            return Some(round_two_decimals(kb / 1024.0));
        }
        if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(kb) = parse_kb_field(rest)
        {
            vm_rss_kb = Some(kb);
        }
    }
    vm_rss_kb.map(|kb| round_two_decimals(kb / 1024.0))
}

fn parse_kb_field(rest: &str) -> Option<f64> {
    let val: f64 = rest.split_whitespace().next()?.parse().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val)
}

fn round_two_decimals(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Sample the current process's peak resident set size (`peak_rss_mb`) in MiB without `unsafe`.
///
/// - Linux: parses `VmHWM` (fallback `VmRSS`) from `/proc/self/status`.
/// - macOS: queries `ps -o rss= -p <pid>`.
/// - Windows: queries `PeakWorkingSet64` via PowerShell (`Get-Process`).
#[must_use]
pub fn sample_peak_rss_mb() -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        parse_proc_status_peak_rss_mb(&status)
    }
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let kb: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .ok()?;
        (kb.is_finite() && kb >= 0.0).then_some(round_two_decimals(kb / 1024.0))
    }
    #[cfg(windows)]
    {
        let cmd = format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id());
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &cmd])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let bytes: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .ok()?;
        (bytes.is_finite() && bytes >= 0.0).then_some(round_two_decimals(bytes / (1024.0 * 1024.0)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}
