//! Local diagnostics shared by the desktop and the CLI. Only bounded numeric
//! samples and allowlisted failure metadata can enter the exported journals.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Persisted failure journal filename (`services.diagnostics.py`).
pub const JOURNAL_NAME: &str = "diagnostic-failures.json";
/// Persisted metrics filename (`services.diagnostics.py`).
pub const METRICS_NAME: &str = "diagnostic-metrics.json";
/// Maximum failure events inspected/retained.
pub const MAX_FAILURES: usize = 50;
/// Maximum samples inspected/retained per allowlisted metric.
pub const MAX_METRIC_SAMPLES: usize = 100;
/// Maximum diagnostic file size read from disk (1 MiB).
pub const MAX_DIAGNOSTIC_FILE_BYTES: u64 = 1024 * 1024;
/// Fixed privacy notice included in exported diagnostics reports.
pub const DIAGNOSTICS_PRIVACY_NOTE: &str =
    "No transcript, audio, log messages, paths, credentials, hostnames or pairing data included.";

const SERVICES_COMPONENTS: &[&str] = &[
    "recorder",
    "audio_processor",
    "application_controller",
    "database",
    "history_manager",
    "runtime.transcription",
    "components",
    "local_asr",
    "streaming_transcriber",
    "app_update",
    "remote_engine",
];

/// Allowlisted failure journal component identifiers (`services.diagnostics.py`).
pub const ALLOWED_COMPONENTS: &[&str] = &[
    "recorder",
    "audio_processor",
    "application_controller",
    "database",
    "history_manager",
    "runtime.transcription",
    "components",
    "local_asr",
    "streaming_transcriber",
    "app_update",
    "remote_engine",
    "transcriber",
    "ui",
    "meeting",
    "application",
];

/// Allowlisted failure journal exception categories (`services.diagnostics.py`).
pub const ALLOWED_CATEGORIES: &[&str] = &[
    "TimeoutError",
    "PermissionError",
    "FileNotFoundError",
    "MemoryError",
    "ConnectionError",
    "OSError",
    "ValueError",
    "RuntimeError",
    "Error",
    "LoggedError",
];

/// Allowlisted diagnostic metric names (`services.diagnostics.py`).
pub const METRIC_NAMES: &[&str] = &[
    "startup_to_window_s",
    "stop_to_result_s",
    "cancel_s",
    "shutdown_s",
    "stop_to_paste_s",
    "result_to_paste_s",
    "clipboard_stage_s",
    "captured_frames",
    "dropped_frames",
    "device_switches",
    "input_overflows",
    "peak_rss_mb",
    "context_capture_ms",
    "context_capture_timeouts",
    "mouse_hook_callback_ms",
    "keyboard_hook_callback_ms",
];

// Keep the extra WebView frame time local to the Rust startup profiler.
// Shared reports and CLI exports use Python's exact METRIC_NAMES list.
const FIRST_FRAME: &str = "startup_to_ready_s";

fn journal_metric(name: &str) -> bool {
    name == FIRST_FRAME || METRIC_NAMES.contains(&name)
}

fn normalize_iso_timestamp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.contains('T') && !trimmed.contains(' ') {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.to_rfc3339());
    }
    // Support space-separated timestamps with offset (`2026-11-14 10:00:00+01:30`).
    let t_form = trimmed.replacen(' ', "T", 1);
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&t_form) {
        return Some(dt.to_rfc3339());
    }
    // Support naive ISO datetimes (`2026-11-14T10:00:00` or with fractional seconds).
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(&t_form, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(ndt.format("%Y-%m-%dT%H:%M:%S").to_string());
    }
    None
}

/// Revalidate persisted failure journal events (`services.diagnostics.py:_failure_events`).
///
/// Only the last [`MAX_FAILURES`] (50) raw entries are inspected before filtering.
/// Only allowlisted `component` and `category` values, valid ISO timestamps, and integer `line`
/// values in `1..=99999` (else `null`) are retained; all extra keys (such as `message` or
/// `traceback`) are stripped.
#[must_use]
pub fn sanitize_failure_events(raw: &Value) -> Vec<Value> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    let start = arr.len().saturating_sub(MAX_FAILURES);
    let mut out = Vec::new();
    for item in &arr[start..] {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(utc_raw) = obj.get("utc").and_then(Value::as_str) else {
            continue;
        };
        let Some(utc) = normalize_iso_timestamp(utc_raw) else {
            continue;
        };
        let Some(component) = obj
            .get("component")
            .and_then(Value::as_str)
            .filter(|c| ALLOWED_COMPONENTS.contains(c))
        else {
            continue;
        };
        let Some(category) = obj
            .get("category")
            .and_then(Value::as_str)
            .filter(|c| ALLOWED_CATEGORIES.contains(c))
        else {
            continue;
        };
        let line: Value = match obj.get("line") {
            Some(Value::Number(n)) => n
                .as_i64()
                .filter(|&l| (1..=99_999).contains(&l))
                .map_or(Value::Null, |l| json!(l)),
            _ => Value::Null,
        };
        out.push(json!({
            "utc": utc,
            "component": component,
            "category": category,
            "line": line,
        }));
    }
    out
}

/// Revalidate persisted metric sample lists (`services.diagnostics.py:_metric_samples`).
///
/// Unknown metric names and non-array values are dropped. For each allowlisted metric, only the
/// last [`MAX_METRIC_SAMPLES`] (100) raw values are inspected before filtering; values must be
/// non-boolean, finite numbers in `0.0..=1e12`.
#[must_use]
pub fn sanitize_metric_samples(raw: &Value) -> BTreeMap<String, Vec<f64>> {
    filter_samples(raw, |name| METRIC_NAMES.contains(&name))
}

fn filter_samples(raw: &Value, allowed: impl Fn(&str) -> bool) -> BTreeMap<String, Vec<f64>> {
    let Some(obj) = raw.as_object() else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (name, val) in obj {
        if !allowed(name) {
            continue;
        }
        let Some(arr) = val.as_array() else {
            continue;
        };
        let start = arr.len().saturating_sub(MAX_METRIC_SAMPLES);
        let mut samples = Vec::new();
        for entry in &arr[start..] {
            if entry.is_boolean() {
                continue;
            }
            if let Some(num) = entry.as_f64()
                && num.is_finite()
                && (0.0..=1e12).contains(&num)
            {
                samples.push(if num == 0.0 { 0.0 } else { num });
            }
        }
        if !samples.is_empty() {
            out.insert(name.clone(), samples);
        }
    }
    out
}

/// Map a logger name, optional exception class name, and optional source line into a
/// privacy-safe failure event (`services.diagnostics.py:FailureCapture`).
#[must_use]
pub fn classify_failure_event(
    logger_name: &str,
    exception_name: Option<&str>,
    line: Option<i64>,
) -> Value {
    let aliases = [
        ("ow_audio::recorder", "recorder"),
        ("ow_audio", "audio_processor"),
        ("ow_db", "database"),
        ("ow_engine::streaming", "streaming_transcriber"),
        ("ow_engine", "local_asr"),
        ("ow_remote", "remote_engine"),
        ("ow_meeting", "meeting"),
        ("ow_platform::components", "components"),
        ("ow_platform::updater", "app_update"),
        ("openwhisper_app_lib::controller", "application_controller"),
        ("openwhisper_app_lib", "ui"),
        ("services.audio.recorder", "recorder"),
        ("services.audio.audio_processor", "audio_processor"),
        ("services.storage.database", "database"),
        ("services.storage.history_manager", "history_manager"),
        ("services.update.components", "components"),
        (
            "services.speech.streaming_transcriber",
            "streaming_transcriber",
        ),
        ("services.update.app_update", "app_update"),
        ("services.remote_asr", "remote_engine"),
    ];
    let known = aliases.iter().find(|(prefix, _)| {
        logger_name
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with("::") || tail.starts_with('.'))
    });
    let component = if let Some((_, name)) = known {
        *name
    } else if let Some(rest) = logger_name.strip_prefix("services.") {
        SERVICES_COMPONENTS
            .iter()
            .copied()
            .find(|&comp| {
                rest == comp
                    || rest
                        .strip_prefix(comp)
                        .is_some_and(|tail| tail.starts_with('.'))
            })
            .unwrap_or("application")
    } else if logger_name == "transcriber" || logger_name.starts_with("transcriber.") {
        "transcriber"
    } else if logger_name == "ui_qt" || logger_name.starts_with("ui_qt.") {
        "ui"
    } else if logger_name == "meeting" || logger_name.starts_with("meeting.") {
        "meeting"
    } else {
        "application"
    };

    let category = match exception_name {
        None => "LoggedError",
        Some("TimeoutError") => "TimeoutError",
        Some("PermissionError") => "PermissionError",
        Some("FileNotFoundError") => "FileNotFoundError",
        Some("MemoryError") => "MemoryError",
        Some(
            "ConnectionError"
            | "ConnectionResetError"
            | "ConnectionRefusedError"
            | "BrokenPipeError"
            | "ConnectionAbortedError",
        ) => "ConnectionError",
        Some("OSError") => "OSError",
        Some("ValueError" | "UnicodeDecodeError" | "UnicodeEncodeError") => "ValueError",
        Some("RuntimeError" | "NotImplementedError" | "RecursionError") => "RuntimeError",
        Some(_) => "Error",
    };

    let safe_line = line
        .filter(|&l| (1..=99_999).contains(&l))
        .map_or(Value::Null, |l| json!(l));

    json!({
        "component": component,
        "category": category,
        "line": safe_line,
    })
}

pub fn read_bounded_json(path: &Path) -> Option<Value> {
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_DIAGNOSTIC_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_DIAGNOSTIC_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_DIAGNOSTIC_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// A single bounded buffer is swapped out before doing any filesystem work.
/// No write, previous-profile load or join ever runs on the recording thread.
#[derive(Default)]
struct Batch {
    samples: BTreeMap<String, Vec<f64>>,
    failures: Vec<Value>,
}

fn append<T>(values: &mut Vec<T>, mut items: Vec<T>, limit: usize) {
    values.append(&mut items);
    if values.len() > limit {
        values.drain(..values.len() - limit);
    }
}

impl Batch {
    fn load(folder: &Path) -> Self {
        Self {
            samples: read_bounded_json(&folder.join(METRICS_NAME))
                .map(|v| filter_samples(&v, journal_metric))
                .unwrap_or_default(),
            failures: read_bounded_json(&folder.join(JOURNAL_NAME))
                .map(|v| sanitize_failure_events(&v))
                .unwrap_or_default(),
        }
    }

    fn save(&mut self, folder: &Path, updates: Batch) -> bool {
        let mut saved = true;
        if !updates.samples.is_empty() {
            for (name, values) in updates.samples {
                append(
                    self.samples.entry(name).or_default(),
                    values,
                    MAX_METRIC_SAMPLES,
                );
            }
            saved &= atomic_json(folder, METRICS_NAME, &self.samples).is_ok();
        }
        if !updates.failures.is_empty() {
            append(&mut self.failures, updates.failures, MAX_FAILURES);
            saved &= atomic_json(folder, JOURNAL_NAME, &self.failures).is_ok();
        }
        saved
    }
}

fn atomic_json(folder: &Path, name: &str, value: &impl serde::Serialize) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(temp.as_file_mut(), value)?;
    let path = folder.join(name);
    #[cfg(windows)]
    return replace_journal(temp, &path, std::thread::sleep);
    #[cfg(not(windows))]
    temp.persist(path).map(drop).map_err(|err| err.error)
}

// Windows may deny an atomic replacement while a diagnostics reader has
// the old file open. Retry only on the writer thread and keep the last
// complete journal in place. The shutdown caller still waits at most 100 ms.
#[cfg(windows)]
fn replace_journal(
    mut temp: tempfile::NamedTempFile,
    path: &Path,
    mut wait: impl FnMut(Duration),
) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    };
    let mut delays = [2, 5, 10, 20].into_iter();
    loop {
        let failure = match temp.persist(path) {
            Ok(_) => return Ok(()),
            Err(failure) => failure,
        };
        if matches!(
            failure.error.raw_os_error().map(|code| code as u32),
            Some(ERROR_ACCESS_DENIED | ERROR_LOCK_VIOLATION | ERROR_SHARING_VIOLATION)
        ) && let Some(ms) = delays.next()
        {
            temp = failure.file;
            wait(Duration::from_millis(ms));
        } else {
            return Err(failure.error);
        }
    }
}

#[derive(Default)]
struct State {
    pending: Batch,
    generation: u64,
    completed: u64,
    saved: u64,
    closing: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Clone)]
struct Writer {
    shared: Arc<Shared>,
    wake: mpsc::SyncSender<()>,
}

/// Inert by default, including in isolated tools and tests.
#[derive(Clone, Default)]
pub struct Diagnostics(Option<Writer>);

impl Diagnostics {
    pub fn start(folder: PathBuf) -> Self {
        Self::spawn(move || {
            let mut history = Batch::load(&folder);
            move |updates| history.save(&folder, updates)
        })
    }

    fn spawn<F: FnMut(Batch) -> bool + Send + 'static>(
        setup: impl FnOnce() -> F + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let (wake, rx) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("ow-diagnostics".into())
            .spawn(move || {
                let mut save = setup();
                while rx.recv().is_ok() {
                    let (generation, batch) = {
                        let Ok(mut s) = worker.state.lock() else {
                            break;
                        };
                        if s.completed == s.generation {
                            if s.closing {
                                break;
                            }
                            continue;
                        }
                        (s.generation, std::mem::take(&mut s.pending))
                    };
                    // No logging on a write failure. That would feed our own failure journal.
                    let saved = save(batch);
                    let Ok(mut s) = worker.state.lock() else {
                        break;
                    };
                    s.completed = generation;
                    if saved {
                        s.saved = generation;
                    }
                    worker.changed.notify_all();
                    if s.closing && s.generation == generation {
                        break;
                    }
                }
            });
        if thread.is_err() {
            return Self::default();
        }
        Self(Some(Writer { shared, wake }))
    }

    fn update(&self, change: impl FnOnce(&mut Batch) -> bool) {
        let Some(w) = &self.0 else { return };
        let Ok(mut s) = w.shared.state.lock() else {
            return;
        };
        if !s.closing && change(&mut s.pending) {
            s.generation += 1;
            let _ = w.wake.try_send(());
        }
    }

    pub fn record(&self, values: &[(&str, f64)]) {
        self.update(|batch| {
            let mut changed = false;
            for &(name, value) in values {
                if !journal_metric(name) || !(0.0..=1e12).contains(&value) {
                    continue;
                }
                let series = batch.samples.entry(name.to_owned()).or_default();
                if series.len() == MAX_METRIC_SAMPLES {
                    series.remove(0);
                }
                series.push(value);
                changed = true;
            }
            changed
        });
    }

    /// Operate solely on static tracing metadata. Never accept the error text,
    /// format parameters, source path, or a caller-provided timestamp.
    pub fn failure(&self, target: &str, line: Option<u32>) {
        self.update(|batch| {
            let mut event = classify_failure_event(target, None, line.map(i64::from));
            event["utc"] = Value::String(
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
            );
            if batch.failures.len() == MAX_FAILURES {
                batch.failures.remove(0);
            }
            batch.failures.push(event);
            true
        });
    }

    /// Shutdown has a fixed budget even when the filesystem has stopped responding.
    pub fn close(&self) -> bool {
        self.close_with_timeout(Duration::from_millis(100))
    }

    fn close_with_timeout(&self, timeout: Duration) -> bool {
        let Some(w) = &self.0 else { return true };
        let Ok(mut s) = w.shared.state.lock() else {
            return false;
        };
        s.closing = true;
        let _ = w.wake.try_send(());
        w.shared
            .changed
            .wait_timeout_while(s, timeout, |s| s.completed < s.generation)
            .is_ok_and(|(s, _)| s.saved == s.generation)
    }
}

/// Named startup timings match Python's per-phase log summary. Names are
/// fixed by the executable, independent of file paths and launch arguments.
pub struct StartupProfiler {
    start: Instant,
    marks: Vec<(&'static str, Duration)>,
}

impl Default for StartupProfiler {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            marks: Vec::new(),
        }
    }
}

impl StartupProfiler {
    pub fn mark(&mut self, name: &'static str) -> Duration {
        let elapsed = self.start.elapsed();
        self.marks.push((name, elapsed));
        elapsed
    }

    pub fn window_shown(&mut self, diagnostics: &Diagnostics) {
        let elapsed = self.mark("main_window_shown");
        diagnostics.record(&[("startup_to_window_s", elapsed.as_secs_f64())]);
    }

    pub fn interface_ready(&mut self, diagnostics: &Diagnostics) {
        let elapsed = self.mark("main_interface_painted");
        diagnostics.record(&[(FIRST_FRAME, elapsed.as_secs_f64())]);
    }

    pub fn log_summary(&self) {
        tracing::info!("Startup timing summary:");
        let mut previous = Duration::ZERO;
        for &(name, elapsed) in &self.marks {
            tracing::info!(
                "  {name:<32} total={:7.3}s delta={:7.3}s",
                elapsed.as_secs_f64(),
                (elapsed - previous).as_secs_f64()
            );
            previous = elapsed;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn reader_during_atomic_replacement_keeps_both_launch_samples() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(METRICS_NAME);
        let old = json!({"startup_to_window_s": [0.35]});
        let new = json!({"startup_to_window_s": [0.35], "startup_to_ready_s": [0.36]});
        atomic_json(dir.path(), METRICS_NAME, &old).unwrap();
        let mut reader = Some(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
                .unwrap(),
        );
        let mut temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        serde_json::to_writer(temp.as_file_mut(), &new).unwrap();
        replace_journal(temp, &path, |_| {
            if let Some(reader) = reader.take() {
                assert_eq!(serde_json::from_reader::<_, Value>(reader).unwrap(), old);
            }
        })
        .unwrap();
        assert!(reader.is_none());
        assert_eq!(read_bounded_json(&path), Some(new));
    }

    #[test]
    fn native_visibility_and_first_application_frame_are_distinct() {
        let tmp = tempfile::tempdir().unwrap();
        let capture = Diagnostics::start(tmp.path().to_owned());
        let mut startup = StartupProfiler::default();
        startup.window_shown(&capture);
        startup.interface_ready(&capture);
        assert!(capture.close_with_timeout(Duration::from_secs(3)));
        let values = read_bounded_json(&tmp.path().join(METRICS_NAME)).unwrap();
        let exported = sanitize_metric_samples(&values);
        assert!(!exported.contains_key(FIRST_FRAME));
        let local = Batch::load(tmp.path());
        let visible = &exported["startup_to_window_s"];
        let ready = &local.samples[FIRST_FRAME];
        assert_eq!((visible.len(), ready.len()), (1, 1));
        assert!(ready[0] >= visible[0]);
    }

    #[test]
    fn restart_revalidates_files_and_retains_only_known_bounded_values() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        fs::write(
            folder.join(METRICS_NAME),
            r#"{"cancel_s":[0.15,false,"private",-1],"private":[3]}"#,
        )
        .unwrap();
        fs::write(folder.join(JOURNAL_NAME), r#"[{"utc":"2026-12-01T15:00:00Z","component":"ui","category":"Error","line":2,"message":"private"}]"#).unwrap();
        let capture = Diagnostics::start(folder.into());
        capture.record(&[
            ("private", 1.),
            ("cancel_s", f64::NAN),
            ("cancel_s", f64::INFINITY),
            ("cancel_s", -1.),
            ("cancel_s", 1e13),
            ("clipboard_stage_s", 0.),
        ]);
        for n in 0..110 {
            capture.record(&[("stop_to_result_s", n as f64)]);
        }
        capture.failure("ow_audio::recorder", Some(44));
        assert!(capture.close_with_timeout(Duration::from_secs(3)));
        capture.record(&[("cancel_s", 123.)]);
        let history = Batch::load(folder);
        assert_eq!(history.samples.len(), 3);
        assert_eq!(history.samples["cancel_s"], [0.15]);
        assert_eq!(history.samples["clipboard_stage_s"], [0.]);
        assert_eq!(history.samples["stop_to_result_s"].len(), 100);
        assert_eq!(history.samples["stop_to_result_s"][0], 10.);
        assert_eq!(history.failures.len(), 2);
        assert_eq!(history.failures[1]["component"], "recorder");
        assert_eq!(history.failures[1]["line"], 44);
        let capture = Diagnostics::start(folder.into());
        for n in 0..60 {
            capture.failure("private", Some(n));
        }
        capture.record(&[("cancel_s", 0.7)]);
        assert!(capture.close_with_timeout(Duration::from_secs(3)));
        let history = Batch::load(folder);
        assert_eq!(history.failures.len(), 50);
        assert_eq!(history.failures[0]["line"], 10);
        assert_eq!(history.samples["cancel_s"], [0.15, 0.7]);
        for name in [JOURNAL_NAME, METRICS_NAME] {
            assert!(
                !fs::read_to_string(folder.join(name))
                    .unwrap()
                    .contains("private")
            );
        }
    }

    #[test]
    fn stalled_storage_coalesces_updates_and_shutdown_returns_before_io() {
        let (snapshots, received) = mpsc::channel();
        let (release, stall) = mpsc::channel();
        let capture = Diagnostics::spawn(move || {
            let mut blocked = Some(stall);
            move |batch: Batch| {
                snapshots.send(batch.samples["cancel_s"].clone()).unwrap();
                if let Some(wait) = blocked.take() {
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                true
            }
        });
        capture.record(&[("cancel_s", 1.)]);
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), [1.]);
        let start = Instant::now();
        for i in 0..1000 {
            capture.record(&[("cancel_s", i as f64)]);
        }
        assert!(!capture.close());
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(received.try_recv().is_err());
        release.send(()).unwrap();
        assert!(capture.close_with_timeout(Duration::from_secs(2)));
        let values = received.recv().unwrap();
        assert_eq!(values.len(), 100);
        assert_eq!(values.first(), Some(&900.));
        assert_eq!(values.last(), Some(&999.));
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn failed_write_is_best_effort_and_never_replaces_an_unrelated_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("existing-file");
        fs::write(&path, "keep").unwrap();
        let capture = Diagnostics::start(path.clone());
        capture.failure("ow_remote", None);
        capture.record(&[("shutdown_s", 0.25)]);
        assert!(!capture.close_with_timeout(Duration::from_secs(2)));
        assert_eq!(fs::read_to_string(path).unwrap(), "keep");
    }
}
