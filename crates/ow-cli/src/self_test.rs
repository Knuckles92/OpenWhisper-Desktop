//! `--self-test [--installed] [--install-dir <dir>]` health verification command.
//!
//! Exercises core subsystems in an isolated temporary directory without touching
//! user data or requiring audio hardware / GPU runtimes:
//! 1. Core `AppSettings` round-trip & validation.
//! 2. SQLite migrations (`LATEST_SCHEMA_VERSION`) + FTS5 search round-trip.
//! 3. Audio 48 kHz -> 16 kHz `SincResampler` + 16 kHz mono PCM16 WAV round-trip.
//! 4. `SpeechScheduler` exclusive lease cycle, busy refusal + preview teardown, and decode.
//! 5. Portable `.owbackup` creation, cryptographic validation, and staged restore.
//! 6. With `--installed`, validates the staged installation directory's `.openwhisper-update.json`
//!    manifest, managed topology, and SHA-256 checksums for every manifest file.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ow_audio::{
    SincResampler, TARGET_SAMPLE_RATE_HZ, read_wav_as_16k_mono_f32, write_wav_16k_mono_f32,
};
use ow_core::{AppIdentity, AppInfo, AppPaths, AppSettings, MeetingSpeakerIdBackend};
use ow_db::{
    BackupCreateOptions, Database, HistoryFilter, HistoryRepository, LATEST_SCHEMA_VERSION,
    NewHistoryEntry, apply_staged_restore, create_backup, inspect_backup, stage_restore,
    validate_backup,
};
use ow_engine::Transcript;
use ow_engine::backend::{FakeSpeechBackend, TranscribeOptions};
use ow_engine::cloud::ReqwestCloudTransport;
use ow_engine::scheduler::{
    BusyReason, ClaimGates, SpeechJob, SpeechLane, SpeechScheduler, StopRecordingOutcome,
};
use ow_engine::streaming::{StreamingConfig, StreamingPreviewMachine};
use ow_platform::components::sha256_file_cancelable;
use ow_platform::edition::{EDITION_FILE, Edition};
use ow_platform::process::CancelToken;
use ow_platform::updater::{
    APP_EXE_NAME, MANIFEST_FILE_NAME, MANIFEST_SCHEMA_VERSION, UPDATER_EXE_NAME, UpdateManifest,
    check_topology, validate_member_name,
};
use ow_remote::tls::HostIdentity;
use serde::Serialize;
use tempfile::TempDir;

const SELF_TEST_USAGE: &str = "\
Usage: openwhisper-cli --self-test [--installed] [--install-dir <dir>] [--expect-edition full|client]

Validate settings, SQLite + FTS5, audio resampling + WAV I/O, speech scheduler
leasing, and backup/restore round-trips in an isolated temporary folder.
With --installed, also verify the staged install manifest and layout.
";

/// Parsed arguments for `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfTestArgs {
    pub installed: bool,
    pub install_dir: Option<PathBuf>,
    pub expected_edition: Option<Edition>,
}

/// Outcome of a single self-test check.
#[derive(Debug, Clone, Serialize)]
pub struct CheckOutcome {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Aggregate self-test report.
#[derive(Debug, Clone, Serialize)]
pub struct SelfTestReport {
    pub product: String,
    pub version: String,
    pub installed_check: bool,
    pub passed: bool,
    pub checks: Vec<CheckOutcome>,
}

/// Parse arguments after `--self-test`.
pub fn parse_self_test_args(args: &[String]) -> Result<Option<SelfTestArgs>, String> {
    let mut installed = false;
    let mut expected_edition = None;
    let mut install_dir: Option<PathBuf> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(None),
            "--installed" => {
                installed = true;
                i += 1;
            }
            "--expect-edition" => {
                let value = args
                    .get(i + 1)
                    .and_then(|s| Edition::parse(s))
                    .ok_or("--expect-edition requires full or client")?;
                if expected_edition.replace(value).is_some() {
                    return Err("Specify --expect-edition only once.".into());
                }
                installed = true;
                i += 2;
            }
            "--install-dir" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--install-dir requires a directory path".to_owned());
                };
                install_dir = Some(PathBuf::from(val));
                i += 2;
            }
            other => {
                return Err(format!("unrecognized argument: {other}"));
            }
        }
    }

    Ok(Some(SelfTestArgs {
        installed,
        install_dir,
        expected_edition,
    }))
}

/// Execute the `--self-test` CLI command.
pub fn run_self_test_command(args: &[String]) -> i32 {
    let parsed = match parse_self_test_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{SELF_TEST_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli --self-test: error: {msg}\n\n{SELF_TEST_USAGE}");
            return 2;
        }
    };

    let report = run_self_test(&parsed);
    for check in &report.checks {
        let status = if check.passed { "PASS" } else { "FAIL" };
        println!("[{status}] {}: {}", check.name, check.detail);
    }

    if report.passed {
        if parsed.installed {
            println!("{} installed self-test passed", report.product);
        } else {
            println!("{} self-test passed", report.product);
        }
        0
    } else {
        eprintln!("openwhisper-cli: self-test failed.");
        1
    }
}

/// Run all self-test checks and return a structured report.
#[must_use]
pub fn run_self_test(args: &SelfTestArgs) -> SelfTestReport {
    let info = AppInfo::current();
    let target_dir = args.install_dir.clone().unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    });

    let mut checks = vec![
        run_check("settings_round_trip", check_settings_round_trip),
        run_check("sqlite_migrations_fts5", check_sqlite_migrations_fts5),
        run_check("audio_resampler_wav", check_audio_resampler_wav),
        run_check("speech_scheduler_lease", check_speech_scheduler_lease),
        run_check("backup_validation", check_backup_validation),
        run_check("tls_ca_roots", check_tls_ca_roots),
        run_check("bundled_assets", || {
            check_bundled_assets(&target_dir, args.installed)
        }),
    ];

    if args.installed {
        checks.push(run_check("edition", || {
            let edition = Edition::read(&target_dir)?;
            if let Some(expected) = args.expected_edition
                && edition != Some(expected)
            {
                return Err(format!("Expected a marked {} package.", expected.name()));
            }
            Ok(edition.unwrap_or_default().name().to_owned())
        }));
        checks.push(run_check("installed_layout", || {
            verify_installed_layout(&target_dir)
        }));
    }

    let passed = checks.iter().all(|c| c.passed);
    SelfTestReport {
        product: info.name,
        version: info.version,
        installed_check: args.installed,
        passed,
        checks,
    }
}

fn run_check(name: &'static str, f: impl FnOnce() -> Result<String, String>) -> CheckOutcome {
    match f() {
        Ok(detail) => CheckOutcome {
            name,
            passed: true,
            detail,
        },
        Err(detail) => CheckOutcome {
            name,
            passed: false,
            detail,
        },
    }
}

fn check_settings_round_trip() -> Result<String, String> {
    let sample = r#"{
        "selected_model": "parakeet",
        "ui_theme": "dark",
        "ui_font_scale": 115,
        "meeting_speaker_id_backend": "openai",
        "upstream_preserved_key": "keep-me"
    }"#;
    let parsed = AppSettings::from_json_str(sample).map_err(|e| e.to_string())?;
    parsed.validate().map_err(|e| e.to_string())?;
    if parsed.effective_meeting_speaker_id_backend() != MeetingSpeakerIdBackend::Local {
        return Err("expected saved openai speaker backend to read as local".to_owned());
    }
    let encoded = parsed.to_json_string_pretty().map_err(|e| e.to_string())?;
    let reparsed = AppSettings::from_json_str(&encoded).map_err(|e| e.to_string())?;
    if parsed != reparsed {
        return Err("settings did not round-trip identically".to_owned());
    }
    Ok("AppSettings parse/validate/serialize round-trip verified".to_owned())
}

fn check_sqlite_migrations_fts5() -> Result<String, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let db_path = tmp.path().join("selftest.db");
    let db = Database::open(&db_path).map_err(|e| e.to_string())?;
    let version = db.schema_version().map_err(|e| e.to_string())?;
    if version != LATEST_SCHEMA_VERSION {
        return Err(format!(
            "unexpected schema version {version} (expected {LATEST_SCHEMA_VERSION})"
        ));
    }

    let repo = HistoryRepository::new(db.clone());
    let inserted = repo
        .insert(NewHistoryEntry {
            id: Some("selftest-entry-1".to_owned()),
            raw_text: "OpenWhisper self-test full text search verification".to_owned(),
            cleaned_text: Some("OpenWhisper self-test full text search verification.".to_owned()),
            title: Some("Self-test entry".to_owned()),
            source: Some("self_test".to_owned()),
            engine: Some("fake".to_owned()),
            model: Some("fixture".to_owned()),
            ..NewHistoryEntry::default()
        })
        .map_err(|e| e.to_string())?;

    let hits = repo
        .search("verification", &HistoryFilter::default(), true)
        .map_err(|e| e.to_string())?;
    if hits.len() != 1 || hits[0].entry.id != inserted.id {
        return Err(format!(
            "FTS5 search expected 1 hit for {}, got {}",
            inserted.id,
            hits.len()
        ));
    }
    db.close().map_err(|e| e.to_string())?;
    Ok(format!("SQLite schema v{version} + FTS5 search verified"))
}

fn check_audio_resampler_wav() -> Result<String, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let src_rate = 48_000_u32;
    let src_frames = src_rate as usize / 2; // 0.5 s at 48 kHz
    let input_48k: Vec<f32> = (0..src_frames)
        .map(|i| {
            let t = i as f64 / f64::from(src_rate);
            (2.0 * std::f64::consts::PI * 440.0 * t).sin() as f32 * 0.25
        })
        .collect();

    let mut resampler = SincResampler::to_16khz(src_rate).map_err(|e| e.to_string())?;
    let mut resampled = resampler.push_f32(&input_48k);
    resampled.extend(resampler.flush_f32());

    let expected = (TARGET_SAMPLE_RATE_HZ / 2) as usize;
    if resampled.len().abs_diff(expected) > 64 {
        return Err(format!(
            "unexpected resampled sample count {} (expected ~{expected})",
            resampled.len()
        ));
    }

    let wav_path = tmp.path().join("selftest_16k.wav");
    write_wav_16k_mono_f32(&wav_path, &resampled).map_err(|e| e.to_string())?;
    let loaded = read_wav_as_16k_mono_f32(&wav_path).map_err(|e| e.to_string())?;
    if loaded.len() != resampled.len() {
        return Err(format!(
            "WAV round-trip sample count mismatch: wrote {}, read {}",
            resampled.len(),
            loaded.len()
        ));
    }
    let peak = loaded.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    if !(0.15..=0.35).contains(&peak) {
        return Err(format!("unexpected WAV peak amplitude {peak:.4}"));
    }

    Ok(format!(
        "48kHz->16kHz resampler ({} samples) + WAV round-trip verified",
        loaded.len()
    ))
}

fn check_speech_scheduler_lease() -> Result<String, String> {
    let backend = Arc::new(FakeSpeechBackend::ready());
    backend.push_response(Ok(Transcript {
        text: "scheduler self-test transcript".to_owned(),
        words: Vec::new(),
        segments: Vec::new(),
        audio_processed_s: 0.25,
    }));

    let scheduler = SpeechScheduler::new(backend);
    let lease = scheduler
        .try_acquire_lease(SpeechLane::Dictation, "self-test-1", ClaimGates::default())
        .map_err(|e| e.to_string())?;

    // Verify mutual exclusion while lease is held.
    let busy = scheduler.try_acquire_lease(
        SpeechLane::Dictation,
        "self-test-competing",
        ClaimGates::default(),
    );
    if !matches!(busy, Err(BusyReason::SlotHeld { .. })) {
        return Err("expected competing lease acquisition to fail with SlotHeld".to_owned());
    }

    // Verify a14/a04 refused stop still tears down preview cleanly.
    let mut preview = StreamingPreviewMachine::new(StreamingConfig::default());
    let _ = preview.start_recording("self-test-busy-rec");
    let refused = scheduler.stop_recording_and_claim(
        "self-test-busy-rec",
        ClaimGates {
            backup_in_progress: true,
            ..ClaimGates::default()
        },
        &mut preview,
    );
    if !matches!(refused, StopRecordingOutcome::RefusedBusy { .. }) {
        return Err("expected busy-gated stop_recording_and_claim to refuse".to_owned());
    }

    let handle = scheduler.submit(SpeechJob {
        lane: SpeechLane::Dictation,
        pcm_16k: vec![0.1_f32; 4_000],
        options: TranscribeOptions {
            cancel: lease.cancel_token(),
            ..TranscribeOptions::default()
        },
        coalesce_key: None,
        progress_cb: None,
    });
    let transcript = handle.wait().map_err(|e| e.to_string())?;
    if transcript.text != "scheduler self-test transcript" {
        return Err(format!("unexpected transcript: '{}'", transcript.text));
    }
    let canceled = lease.settle();
    if canceled {
        return Err("lease reported unexpected cancellation".to_owned());
    }
    lease.release();

    // Confirm slot is free again after release.
    let lease2 = scheduler
        .try_acquire_lease(SpeechLane::Dictation, "self-test-2", ClaimGates::default())
        .map_err(|e| format!("slot not released after lease drop: {e}"))?;
    lease2.release();

    Ok("SpeechScheduler lease exclusion, busy refusal, and decode cycle verified".to_owned())
}

fn check_backup_validation() -> Result<String, String> {
    let tmp = TempDir::new().map_err(|e| format!("tempdir: {e}"))?;
    let source = tmp.path().join("source");
    let target = tmp.path().join("target");
    fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;

    let id = AppIdentity::openwhisper();
    let settings = AppSettings::default();
    fs::write(
        source.join(id.settings_file),
        settings
            .to_json_string_pretty()
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let db = Database::open(source.join(id.database_file)).map_err(|e| e.to_string())?;
    HistoryRepository::new(db.clone())
        .insert(NewHistoryEntry {
            id: Some("backup-selftest-1".to_owned()),
            raw_text: "backup validation round-trip".to_owned(),
            ..NewHistoryEntry::default()
        })
        .map_err(|e| e.to_string())?;
    db.close().map_err(|e| e.to_string())?;

    let archive = tmp.path().join("selftest.owbackup");
    let opts = BackupCreateOptions {
        data_root: source,
        include_recordings: true,
        app_version: AppInfo::current().version,
        external: Vec::new(),
        database: None,
        cancel: None,
        identity: id,
    };
    create_backup(&archive, &opts).map_err(|e| e.to_string())?;
    let inspected = inspect_backup(&archive).map_err(|e| e.to_string())?;
    let validated = validate_backup(&archive).map_err(|e| e.to_string())?;
    if inspected.entry_count != 1 || validated.entry_count != 1 {
        return Err(format!(
            "expected 1 entry in backup, got inspect={} validate={}",
            inspected.entry_count, validated.entry_count
        ));
    }

    stage_restore(&archive, &target).map_err(|e| e.to_string())?;
    let applied = apply_staged_restore(&target).map_err(|e| e.to_string())?;
    if applied.is_none() {
        return Err("apply_staged_restore did not apply staged backup".to_owned());
    }

    let restored_db = Database::open(target.join(id.database_file)).map_err(|e| e.to_string())?;
    let entry = HistoryRepository::new(restored_db.clone())
        .get("backup-selftest-1")
        .map_err(|e| e.to_string())?;
    restored_db.close().map_err(|e| e.to_string())?;
    if entry.is_none() {
        return Err("restored database missing expected history entry".to_owned());
    }

    Ok(format!(
        ".owbackup create/validate/stage/apply verified ({} files)",
        validated.file_count
    ))
}

/// Verify TLS backend initialization, rustls crypto/certificate generation, and OS CA root
/// configuration (`a01` A01-15 / A01-79).
pub fn check_tls_ca_roots() -> Result<String, String> {
    if let Ok(cert_file) = std::env::var("SSL_CERT_FILE")
        && !cert_file.trim().is_empty()
        && !Path::new(cert_file.trim()).is_file()
    {
        return Err(format!(
            "SSL_CERT_FILE points to a missing file: {}",
            cert_file.trim()
        ));
    }
    if let Ok(cert_dir) = std::env::var("SSL_CERT_DIR")
        && !cert_dir.trim().is_empty()
        && !Path::new(cert_dir.trim()).is_dir()
    {
        return Err(format!(
            "SSL_CERT_DIR points to a missing directory: {}",
            cert_dir.trim()
        ));
    }

    // 1. Verify async reqwest client initializes with rustls TLS + CA roots.
    reqwest::Client::builder()
        .build()
        .map_err(|e| format!("reqwest rustls TLS client initialization failed: {e}"))?;

    // 2. Verify blocking cloud speech HTTP/TLS transport initializes cleanly.
    ReqwestCloudTransport::new()
        .map_err(|e| format!("cloud TLS transport initialization failed: {e}"))?;

    // 3. Verify rustls server TLS identity + certificate generation works cleanly.
    let identity = HostIdentity::generate("OpenWhisper", "self-test")
        .map_err(|e| format!("TLS host identity generation failed: {e}"))?;
    let _server_cfg = identity
        .server_config()
        .map_err(|e| format!("TLS server config build failed: {e}"))?;

    // 4. Probe system CA root bundle paths (informational alongside bundled webpki roots).
    let os_ca = find_system_ca_bundle();
    match os_ca {
        Some(path) => Ok(format!(
            "rustls TLS + cloud transport + OS CA bundle verified ({})",
            path.display()
        )),
        None => Ok("rustls TLS + webpki CA roots + cloud transport verified".to_owned()),
    }
}

fn find_system_ca_bundle() -> Option<PathBuf> {
    if let Ok(env_file) = std::env::var("SSL_CERT_FILE") {
        let trimmed = env_file.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    #[cfg(unix)]
    {
        for candidate in [
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
            "/etc/ssl/ca-bundle.pem",
            "/etc/ssl/cert.pem",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Only the installed CLI may ask its own sibling to verify Tauri assets.
/// Never execute programs in an arbitrary directory supplied to --install-dir.
fn installed_desktop(dir: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if !ow_platform::updater::paths_refer_to_same_dir(exe.parent()?, dir) {
        return None;
    }
    let name = if cfg!(windows) {
        APP_EXE_NAME
    } else if cfg!(target_os = "macos") {
        "OpenWhisper"
    } else {
        "openwhisper"
    };
    let path = dir.join(name);
    path.symlink_metadata().ok()?.is_file().then_some(path)
}

/// Verify bundled UI/runtime asset layout (`a01` A01-15 / A01-79).
///
/// Installed copies check the embedded Tauri UI. Older external webui trees
/// can also be verified without executing anything in the supplied folder.
/// In non-installed (source/dev) runs, verifies `AppPaths` resolution and reports any
/// discovered bundled or source UI layout.
pub fn check_bundled_assets(install_dir: &Path, require_installed: bool) -> Result<String, String> {
    let paths = AppPaths::resolve_current();
    if paths.data_dir.as_os_str().is_empty() || paths.local_app_dir.as_os_str().is_empty() {
        return Err("AppPaths resolved empty data_dir or local_app_dir".to_owned());
    }

    let ui_candidates = [
        install_dir.join("webui/index.html"),
        install_dir.join("webui/dist/index.html"),
        install_dir.join("ui/dist/index.html"),
    ];
    let found_ui = ui_candidates
        .iter()
        .find(|p| p.is_file() && fs::metadata(p).is_ok_and(|m| m.len() > 0));

    if require_installed {
        if found_ui.is_none()
            && let Some(desktop) = installed_desktop(install_dir)
        {
            let status = std::process::Command::new(desktop)
                .arg("--verify-bundled-ui")
                .status()
                .map_err(|e| format!("Could not check the desktop UI: {e}"))?;
            if status.success() {
                return Ok("Tauri verified the embedded UI and referenced assets".into());
            }
            return Err("Embedded UI is missing or incomplete".into());
        }
        let Some(ui_path) = found_ui else {
            return Err(format!(
                "missing non-empty bundled UI entrypoint (webui/index.html or webui/dist/index.html) in {}",
                install_dir.display()
            ));
        };
        let has_app_bin = [APP_EXE_NAME, "openwhisper"]
            .iter()
            .any(|name| install_dir.join(name).is_file());
        if !has_app_bin {
            return Err(format!(
                "missing primary application binary ({APP_EXE_NAME} or openwhisper) in {}",
                install_dir.display()
            ));
        }
        return Ok(format!(
            "bundled UI asset ({}) and app binary verified in {}",
            ui_path
                .strip_prefix(install_dir)
                .unwrap_or(ui_path)
                .display(),
            install_dir.display()
        ));
    }

    if let Some(ui_path) = found_ui {
        return Ok(format!(
            "bundled UI assets verified ({})",
            ui_path.display()
        ));
    }

    // Source/dev build tree fallback: walk up from current dir / exe dir looking for `ui/index.html` or `ui/dist/index.html`.
    for start in [
        install_dir.to_path_buf(),
        std::env::current_dir().unwrap_or_default(),
    ] {
        let mut cursor = Some(start.as_path());
        for _ in 0..6 {
            let Some(dir) = cursor else { break };
            for rel in ["ui/dist/index.html", "ui/index.html", "webui/index.html"] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Ok(format!(
                        "AppPaths + source UI layout verified ({})",
                        candidate.display()
                    ));
                }
            }
            cursor = dir.parent();
        }
    }

    Ok(format!(
        "AppPaths layout verified (data_dir={})",
        paths.data_dir.display()
    ))
}

/// Verify a staged installation directory's `.openwhisper-update.json` manifest,
/// managed release topology, required release assets, and every file's size and SHA-256 digest.
pub fn verify_installed_layout(install_dir: &Path) -> Result<String, String> {
    if !install_dir.is_dir() {
        return Err(format!(
            "install directory does not exist: {}",
            install_dir.display()
        ));
    }
    let manifest_path = install_dir.join(MANIFEST_FILE_NAME);
    // The sealed macOS application bundle has no Windows update manifest.
    #[cfg(target_os = "macos")]
    if !manifest_path.is_file()
        && install_dir.ends_with("Contents/MacOS")
        && let Some(bundle) = install_dir.parent().and_then(Path::parent)
        && bundle.extension().is_some_and(|ext| ext == "app")
        && installed_desktop(install_dir).is_some()
    {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle)
            .status()
            .map_err(|err| err.to_string())?;
        return if status.success() {
            Ok("Signed application bundle verified".into())
        } else {
            Err("Application bundle failed signature validation".into())
        };
    }
    if !manifest_path.is_file() {
        return Err(format!(
            "missing install manifest {} in {}",
            MANIFEST_FILE_NAME,
            install_dir.display()
        ));
    }

    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed reading {}: {e}", manifest_path.display()))?;
    let manifest: UpdateManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid manifest JSON in {}: {e}", manifest_path.display()))?;
    let marker = Edition::read(install_dir)?;
    if marker.unwrap_or_default() != manifest.edition
        || marker.is_some() != manifest.files.contains_key(EDITION_FILE)
    {
        return Err("Installed edition does not match the package manifest.".into());
    }

    if manifest.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(format!(
            "unsupported manifest schema_version {} (expected {MANIFEST_SCHEMA_VERSION})",
            manifest.schema_version
        ));
    }
    if manifest.files.is_empty() {
        return Err("install manifest contains no files".to_owned());
    }

    let cancel = CancelToken::new();
    let mut has_app_entry = false;
    let mut has_updater_entry = false;
    let mut has_webui_entry = false;

    for (rel, entry) in &manifest.files {
        let clean = validate_member_name(rel, false).map_err(|e| e.to_string())?;
        let linux_binary = manifest.architecture.starts_with("linux-")
            && matches!(
                clean.as_str(),
                "openwhisper" | "openwhisper-cli" | "openwhisper-updater"
            );
        if !linux_binary {
            check_topology(&clean, false).map_err(|e| e.to_string())?;
        }

        if clean.eq_ignore_ascii_case(APP_EXE_NAME) || clean.eq_ignore_ascii_case("openwhisper") {
            has_app_entry = true;
        }
        if clean.eq_ignore_ascii_case(UPDATER_EXE_NAME)
            || clean.eq_ignore_ascii_case("openwhisper-cli")
        {
            has_updater_entry = true;
        }
        if clean.eq_ignore_ascii_case("webui/index.html")
            || clean.eq_ignore_ascii_case("webui/dist/index.html")
        {
            has_webui_entry = true;
        }

        let full = install_dir.join(&clean);
        let meta = fs::metadata(&full)
            .map_err(|_| format!("missing installed file declared in manifest: {clean}"))?;
        if !meta.is_file() {
            return Err(format!("manifest entry is not a regular file: {clean}"));
        }
        if meta.len() != entry.size {
            return Err(format!(
                "size mismatch for {clean}: expected {} bytes, found {}",
                entry.size,
                meta.len()
            ));
        }
        let actual_sha = sha256_file_cancelable(&full, &cancel).map_err(|e| e.to_string())?;
        if !actual_sha.eq_ignore_ascii_case(&entry.sha256) {
            return Err(format!(
                "SHA-256 mismatch for {clean}: expected {}, got {actual_sha}",
                entry.sha256
            ));
        }
    }

    if !has_app_entry {
        return Err(format!(
            "install manifest missing primary application binary ({APP_EXE_NAME} or openwhisper)"
        ));
    }
    if !has_updater_entry {
        return Err(format!(
            "install manifest missing updater/CLI helper binary ({UPDATER_EXE_NAME} or openwhisper-cli)"
        ));
    }
    if !has_webui_entry && installed_desktop(install_dir).is_none() {
        return Err(
            "install manifest missing bundled UI entrypoint (webui/index.html or webui/dist/index.html)"
                .to_owned(),
        );
    }

    Ok(format!(
        "install manifest v{} verified ({} files in {})",
        manifest.version,
        manifest.files.len(),
        install_dir.display()
    ))
}
