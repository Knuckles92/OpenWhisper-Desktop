//! Privacy-safe `--diagnostics <out.json> [--force]` report generator.
//!
//! Contracts:
//! - `a01-packaged-registered-only`: `app.packaged` is `true` only when the running
//!   executable sits inside the installer's registered folder (`InstallProbe::is_packaged()`).
//! - Never includes API keys, bearer tokens, passwords, webhook secrets, URLs with credentials,
//!   database contents, or any user transcript / dictionary / snippet / prompt text.
//! - Refuses to overwrite an existing output file unless `--force` is explicitly provided.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use ow_core::{AppInfo, AppPaths, AppSettings, catalog};
use ow_engine::runtime::probe_runtime_dir;
use ow_platform::updater::{DEFAULT_APP_ID, InstallProbe, WindowsRegistryReader, probe_install};
use serde_json::{Value, json};

const DIAGNOSTICS_USAGE: &str = "\
Usage: openwhisper-cli --diagnostics <out.json> [--force]

Write a privacy-safe local diagnostics JSON report. Nothing is uploaded.
Refuses to overwrite an existing file unless --force is passed.
";

/// Parsed arguments for `--diagnostics`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsArgs {
    pub output: PathBuf,
    pub force: bool,
}

/// Parse arguments after `--diagnostics`.
pub fn parse_diagnostics_args(args: &[String]) -> Result<Option<DiagnosticsArgs>, String> {
    let mut output: Option<PathBuf> = None;
    let mut force = false;
    let mut positional_only = false;

    for arg in args {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && (arg == "-h" || arg == "--help") {
            return Ok(None);
        }
        if !positional_only && arg == "--force" {
            force = true;
            continue;
        }
        if !positional_only && arg.starts_with('-') && arg.len() > 1 {
            return Err(format!("unrecognized option: {arg}"));
        }
        if output.is_none() {
            output = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unexpected extra argument: {arg}"));
        }
    }

    let Some(output) = output else {
        return Err("missing required output path (<out.json>)".to_owned());
    };
    Ok(Some(DiagnosticsArgs { output, force }))
}

/// Run the `--diagnostics` CLI command.
pub fn run_diagnostics_command(args: &[String]) -> i32 {
    let parsed = match parse_diagnostics_args(args) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{DIAGNOSTICS_USAGE}");
            return 0;
        }
        Err(msg) => {
            eprintln!("openwhisper-cli --diagnostics: error: {msg}\n\n{DIAGNOSTICS_USAGE}");
            return 2;
        }
    };

    let paths = AppPaths::resolve_current();
    let running_dir = current_exe_dir();
    let probe = probe_install(&WindowsRegistryReader, DEFAULT_APP_ID, running_dir);

    let settings_path = paths.settings_file();
    let (settings, settings_parse_error) = load_settings_for_diagnostics(&settings_path);
    let report = collect_diagnostics_report(&paths, &probe, &settings, settings_parse_error);

    match write_diagnostics_file(&parsed.output, &report, parsed.force) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("openwhisper-cli --diagnostics: {err}");
            1
        }
    }
}

fn current_exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn load_settings_for_diagnostics(path: &Path) -> (AppSettings, Option<String>) {
    if !path.is_file() {
        return (AppSettings::default(), None);
    }
    match fs::read_to_string(path) {
        Ok(raw) => match AppSettings::from_json_str(&raw) {
            Ok(parsed) => (parsed, None),
            Err(_) => (
                AppSettings::default(),
                Some("settings file could not be parsed; using defaults".to_owned()),
            ),
        },
        Err(_) => (
            AppSettings::default(),
            Some("settings file could not be read; using defaults".to_owned()),
        ),
    }
}

use ow_platform::diagnostics::read_bounded_json;
pub use ow_platform::diagnostics::{
    ALLOWED_CATEGORIES, ALLOWED_COMPONENTS, DIAGNOSTICS_PRIVACY_NOTE, JOURNAL_NAME,
    MAX_DIAGNOSTIC_FILE_BYTES, MAX_FAILURES, MAX_METRIC_SAMPLES, METRIC_NAMES, METRICS_NAME,
    classify_failure_event, sanitize_failure_events, sanitize_metric_samples,
};

fn linear_percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p * ((sorted.len() - 1) as f64);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - (lo as f64);
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// Summarize allowlisted metrics with `count`, linearly interpolated `p50` and `p95`,
/// `maximum`, and `latest` (`services.diagnostics.py:_metric_summary`).
#[must_use]
pub fn summarize_metrics(raw: &Value) -> BTreeMap<String, Value> {
    let cleaned = sanitize_metric_samples(raw);
    let mut out = BTreeMap::new();
    for (name, samples) in cleaned {
        let latest = *samples.last().unwrap_or(&0.0);
        let mut sorted = samples;
        sorted.sort_by(f64::total_cmp);
        let count = sorted.len();
        let p50 = linear_percentile(&sorted, 0.50);
        let p95 = linear_percentile(&sorted, 0.95);
        let maximum = *sorted.last().unwrap_or(&0.0);
        out.insert(
            name,
            json!({
                "count": count,
                "p50": p50,
                "p95": p95,
                "maximum": maximum,
                "latest": latest,
            }),
        );
    }
    out
}

/// Build the privacy-safe diagnostics JSON report from resolved paths, install probe,
/// and parsed settings. Never opens the SQLite database or loads any native speech DLL.
#[must_use]
pub fn collect_diagnostics_report(
    paths: &AppPaths,
    probe: &InstallProbe,
    settings: &AppSettings,
    settings_warning: Option<String>,
) -> Value {
    let info = AppInfo::current();

    let configured_runtime_dir = std::env::var("OPENWHISPER_RUNTIME_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            let trimmed = settings.speech.runtime_dir.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });

    let engine = engine_summary(settings);
    let packages = component_versions(&paths.runtimes_dir);
    let plugins = ow_automation::plugins::installed(settings);
    let runtime_status = build_runtime_status(paths, configured_runtime_dir.as_deref(), &engine);
    let redacted_settings = build_redacted_settings_summary(settings, settings_warning);

    let failures_raw = read_bounded_json(&paths.log_dir.join(JOURNAL_NAME))
        .or_else(|| read_bounded_json(&paths.data_dir.join(JOURNAL_NAME)))
        .unwrap_or(Value::Null);
    let metrics_raw = read_bounded_json(&paths.log_dir.join(METRICS_NAME))
        .or_else(|| read_bounded_json(&paths.data_dir.join(METRICS_NAME)))
        .unwrap_or(Value::Null);
    let recent_failures = sanitize_failure_events(&failures_raw);
    let metrics_summary = summarize_metrics(&metrics_raw);

    let generated = Utc::now().to_rfc3339();
    json!({
        "schema": 1,
        "schema_version": 1,
        "generated_at": generated,
        "generated_utc": generated,
        "app_version": info.version,
        "packaged": probe.is_packaged(),
        "platform": {
            "system": std::env::consts::OS,
            "machine": std::env::consts::ARCH,
            "cpu_count": std::thread::available_parallelism().ok().map(|n| n.get()),
        },
        "engine": engine,
        "packages": packages,
        "plugins": {
            "installed": plugins.len(),
            "enabled": plugins.iter().filter(|p| p.enabled).count(),
            "safe_mode": ow_automation::plugins::plugins_paused(),
        },
        "recent_metrics": metrics_summary,
        "privacy": DIAGNOSTICS_PRIVACY_NOTE,
        "app": {
            "name": info.name,
            "version": info.version,
            "platform": info.platform,
            "arch": std::env::consts::ARCH,
            "packaged": probe.is_packaged(),
            "install_channel": probe.channel.label(),
            "all_users": probe.all_users,
            "eligible_for_native_update": probe.eligible_for_native_update(),
        },
        "os": {
            "name": std::env::consts::OS,
            "family": std::env::consts::FAMILY,
            "arch": std::env::consts::ARCH,
        },
        "paths": {
            "settings_exists": paths.settings_file().is_file(),
            "database_exists": paths.database_file().is_file(),
        },
        "runtime": runtime_status,
        "settings": redacted_settings,
        "recent_failures": recent_failures,
        "metrics": metrics_summary,
    })
}

const CUSTOM: &str = "default_or_custom";

fn known<'a>(value: &'a str, choices: &[&str]) -> &'a str {
    if choices.contains(&value) {
        value
    } else {
        CUSTOM
    }
}

fn backend(settings: &AppSettings) -> &str {
    let value = settings.speech.selected_model.as_str();
    if catalog::is_local_backend(value) {
        value
    } else {
        known(value, &["local_whisper", "api", "remote"])
    }
}

fn language(code: &str) -> &str {
    catalog::find_language(code).map_or(CUSTOM, |lang| lang.code)
}

fn engine_summary(settings: &AppSettings) -> Value {
    let extra = |key: &str| {
        settings
            .extra
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let local: std::collections::BTreeSet<_> = settings
        .speech
        .local_asr_models
        .values()
        .filter_map(|name| catalog::find_speech_model(name).map(|model| model.key))
        .collect();
    json!({
        "selected_model": backend(settings),
        "whisper_model": catalog::find_whisper_model(extra("whisper_model")).map_or(CUSTOM, |model| model.key),
        "whisper_device": known(extra("whisper_device"), &["auto", "cpu", "cuda"]),
        "whisper_compute_type": known(extra("whisper_compute_type"), &["auto","default","float16","float32","int8","int8_float16","int8_float32","bfloat16"]),
        "local_models": local,
    })
}

// Custom folder names, probe errors and unrecognized manifest versions can
// contain arbitrary text. Only reproduce identifiers from the public catalog.
fn component_versions(folder: &Path) -> BTreeMap<&'static str, Option<&'static str>> {
    let mut versions = BTreeMap::new();
    for component in catalog::COMPONENT_CATALOG {
        let name = component.component_id;
        versions.entry(name).or_insert_with(|| {
            let manifest = read_bounded_json(&folder.join(name).join("manifest.json"))?;
            let version = manifest.get("version")?.as_str()?;
            catalog::COMPONENT_CATALOG
                .iter()
                .find(|c| c.component_id == name && c.version == version)
                .map(|c| c.version)
        });
    }
    versions
}

fn build_runtime_status(paths: &AppPaths, configured: Option<&str>, engine: &Value) -> Value {
    let probe = configured.and_then(|dir| probe_runtime_dir(Path::new(dir)).ok());
    let backends: Vec<_> = probe
        .iter()
        .flat_map(|p| &p.gpu_backends)
        .map(|g| format!("{g:?}").to_ascii_lowercase())
        .collect();
    json!({
        "selected_model": engine["selected_model"],
        "local_asr_models": engine["local_models"],
        "runtime_configured": configured.is_some(),
        "runtime_library_found": probe.is_some(),
        "gpu_backends": backends,
        "local_model_file_count": count_model_files(&paths.models_dir),
    })
}

fn count_model_files(models_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(models_dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| e.path().is_file() || e.path().is_dir())
        .count()
}

/// Strictly allowlisted non-secret settings summary.
///
/// Omits all freeform user text (dictionary terms, snippets, custom cleanup prompts,
/// cleanup rules, transform prompts, meeting context folder paths, remote host lists,
/// webhook/program/action definitions, and `settings.extra` unknown keys) so no secret,
/// credential, or transcript-adjacent data can ever leak into diagnostics output.
fn build_redacted_settings_summary(settings: &AppSettings, warning: Option<String>) -> Value {
    json!({
        "redacted": true,
        "warning": warning.map(|_| "Settings unavailable, using defaults"),
        "general": {
            "minimize_tray": settings.general.minimize_tray,
            "compact_mode": settings.general.compact_mode,
            "host_mode": settings.general.host_mode,
            "developer_mode": settings.general.developer_mode,
        },
        "appearance": {
            "ui_theme": settings.appearance.ui_theme,
            "ui_font_scale": settings.appearance.ui_font_scale,
            "recording_overlay_look": settings.appearance.recording_overlay_look,
        },
        "audio": {
            "recording_trigger_mode": settings.audio.recording_trigger_mode,
            "recording_hands_free_latch": settings.audio.recording_hands_free_latch,
            "recording_retention_mode": settings.audio.recording_retention_mode,
            "streaming_enabled": settings.audio.streaming_enabled,
        },
        "speech": {
            "selected_model": backend(settings),
            "api_endpoint_configured": !settings.speech.api_transcription_endpoint.is_empty(),
            "local_asr_language": language(&settings.speech.local_asr_language),
            "dictation_active_language": language(&settings.speech.dictation_active_language),
            "hf_access_policy": settings.speech.hf_access_policy,
        },
        "paste": {
            "auto_paste": settings.paste.auto_paste,
            "copy_clipboard": settings.paste.copy_clipboard,
            "restore_clipboard": settings.paste.restore_clipboard,
            "app_context_enabled": settings.paste.app_context_enabled,
            "app_context_read_text": settings.paste.app_context_read_text,
        },
        "ai_cleanup": {
            "enabled": settings.ai.transcript_cleanup_enabled,
            "level": settings.ai.transcript_cleanup_level,
            "provider": known(&settings.ai.transcript_cleanup_provider, &["openai","anthropic","ollama","gemini","local","remote","cli"]),
            "has_custom_prompt": !settings.ai.transcript_cleanup_prompt.trim().is_empty(),
        },
        "personalize_counts": {
            "dictionary_entries": settings.personalize.dictation_dictionary.len(),
            "snippets": settings.personalize.dictation_snippets.len(),
            "cleanup_rules": settings.personalize.transcript_cleanup_rules.len(),
            "app_style_overrides": settings.personalize.app_style_overrides.len(),
        },
        "meetings": {
            "asr_source": settings.meetings.meeting_asr_source,
            "language": language(&settings.meetings.meeting_language),
            "effective_speaker_id_backend": settings.effective_meeting_speaker_id_backend(),
            "server_bind": settings.meetings.meeting_server_bind,
            "server_port": settings.meetings.meeting_server_port,
        },
        "automation": {
            "mcp_enabled": settings.automation.mcp_enabled,
            "mcp_port": settings.automation.mcp_port,
            "mcp_events_enabled": settings.automation.mcp_events_enabled,
            "actions_count": settings.automation.actions.len(),
            "webhooks_count": settings.automation.automation_webhooks.len(),
            "programs_count": settings.automation.automation_programs.len(),
            "filters_count": settings.automation.automation_filters.len(),
        },
        "remote": {
            "host_enabled": settings.remote.remote_host_enabled,
            "host_port": settings.remote.remote_host_port,
            "paired_devices_count": settings.remote.remote_host_devices.len(),
            "has_client_config": settings.remote.remote_engine_client.is_some(),
        },
        "updates_backup": {
            "update_check_enabled": settings.updates.update_check_enabled,
            "update_beta_track_enabled": settings.updates.update_beta_track_enabled,
            "backup_auto_enabled": settings.updates.backup_auto_enabled,
            "backup_interval_days": settings.updates.backup_interval_days,
            "backup_keep_count": settings.updates.backup_keep_count,
        },
        "extra_keys_count": settings.extra.len(),
    })
}

/// Write `report` as pretty-printed JSON to `path`, refusing to overwrite unless `force` is `true`.
pub fn write_diagnostics_file(path: &Path, report: &Value, force: bool) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "could not create output directory {}: {e}",
                parent.display()
            )
        })?;
    }

    let mut file = if force {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
    } else {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!(
                "{} already exists, and --diagnostics will not overwrite it without --force.",
                path.display()
            )
        } else {
            format!("could not write report to {}: {e}", path.display())
        }
    })?;

    let mut serialized = serde_json::to_string_pretty(report)
        .map_err(|e| format!("failed to serialize diagnostics report: {e}"))?;
    serialized.push('\n');
    file.write_all(serialized.as_bytes())
        .and_then(|()| file.flush())
        .map_err(|e| format!("failed writing {}: {e}", path.display()))
}
