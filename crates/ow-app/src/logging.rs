//! Sends `tracing` events to the rotating log file and to the console.

use ow_platform::diagnostics::Diagnostics;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use ow_core::identity::AppPaths;
use ow_platform::logs::{LOG_MAX_BYTES, RotatingLog};
use tracing::{Event, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

/// Our own crates at info, libraries only when something is wrong. `RUST_LOG` overrides it.
const DEFAULT_FILTER: &str = "warn,openwhisper_app_lib=info,openwhisper_rune=info,ow_app=info,\
    ow_ai=info,ow_audio=info,ow_automation=info,ow_core=info,ow_db=info,ow_engine=info,\
    ow_meeting=info,ow_platform=info,ow_remote=info,ow_walkthrough=info";

fn application_filter(level: &str) -> String {
    match level.trim().to_ascii_uppercase().as_str() {
        "DEBUG" => DEFAULT_FILTER.replace("=info", "=debug"),
        "WARNING" | "WARN" => "warn".into(),
        "ERROR" | "CRITICAL" => "error".into(),
        _ => DEFAULT_FILTER.into(),
    }
}

#[must_use]
pub fn log_file(paths: &AppPaths) -> PathBuf {
    paths.log_dir.join("openwhisper.log")
}

/// Start logging. A log file that cannot be opened leaves console logging working.
pub fn init() -> Arc<OnceLock<Diagnostics>> {
    let diagnostics = Arc::new(OnceLock::new());
    let paths = AppPaths::resolve_current();
    let file = RotatingLog::open(&log_file(&paths), LOG_MAX_BYTES)
        .inspect_err(|err| eprintln!("Cannot open the log file: {err}"))
        .ok();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        let level = std::env::var("OPENWHISPER_LOG_LEVEL").unwrap_or_default();
        EnvFilter::new(application_filter(&level))
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .event_format(RecordFormat(diagnostics.clone()))
        .with_writer(move || Tee(file.clone()))
        .try_init();
    diagnostics
}

struct Tee(Option<RotatingLog>);

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // A windowed release build has no console.
        let _ = io::stderr().write_all(buf);
        match self.0.as_mut() {
            Some(file) => file.write(buf),
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `2026-12-27 13:05:09,123 - LEVEL - area - message`, the format `ow_platform::logs` reads.
struct RecordFormat(Arc<OnceLock<Diagnostics>>);

impl<S, N> FormatEvent<S, N> for RecordFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        if *meta.level() == tracing::Level::ERROR
            && let Some(capture) = self.0.get()
        {
            capture.failure(meta.target(), meta.line());
        }
        write!(
            writer,
            "{} - {} - {} - ",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f"),
            meta.level(),
            meta.target()
        )?;
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

pub fn reveal(file: &Path) -> Result<(), String> {
    if file.is_file() {
        #[cfg(windows)]
        if Command::new("explorer.exe")
            .arg("/select,")
            .arg(file)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if Command::new("open").arg("-R").arg(file).spawn().is_ok() {
            return Ok(());
        }
    }
    open_folder(file.parent().ok_or("No log folder")?)
}

/// Show a folder in the system file manager.
pub fn open_folder(folder: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "windows") {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(program)
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("Could not open {}: {err}", folder.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_platform::logs::{LogFilter, read_logs};

    #[test]
    fn log_verbosity_accepts_python_levels_without_enabling_dependency_debug_logs() {
        assert_eq!(application_filter("debug").split(',').next(), Some("warn"));
        assert!(application_filter("DEBUG").contains("ow_engine=debug"));
        assert_eq!(application_filter(" warning "), "warn");
        assert_eq!(application_filter("error"), "error");
        assert_eq!(application_filter("INFO"), DEFAULT_FILTER);
        assert_eq!(application_filter("invalid,reqwest=trace"), DEFAULT_FILTER);
    }

    #[test]
    fn diagnostic_errors_contain_metadata_only() {
        let folder = tempfile::tempdir().unwrap();
        let capture = Diagnostics::start(folder.path().into());
        let subscriber = tracing_subscriber::fmt()
            .event_format(RecordFormat(Arc::new(OnceLock::from(capture.clone()))))
            .with_writer(io::sink)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!("unrelated warning");
            tracing::error!(target: "ow_remote::client", url="private.example", "private message");
        });
        assert!(capture.close());
        let json =
            std::fs::read_to_string(folder.path().join(ow_platform::diagnostics::JOURNAL_NAME))
                .unwrap();
        assert!(!json.contains("private"));
        let rows: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["component"], "remote_engine");
        assert_eq!(rows[0]["category"], "LoggedError");
        assert!(rows[0]["line"].is_number());
    }

    #[test]
    fn events_are_written_in_the_format_the_viewer_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("openwhisper.log");
        let file = RotatingLog::open(&path, LOG_MAX_BYTES).unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::new(DEFAULT_FILTER))
            .with_ansi(false)
            .event_format(RecordFormat(Default::default()))
            .with_writer(move || Tee(Some(file.clone())))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(count = 2, "recordings recovered");
            tracing::warn!("microphone changed");
            tracing::debug!("not kept");
            tracing::info!(target: "hyper", "library chatter");
        });
        let page = read_logs(&path, &LogFilter::default());
        assert_eq!(page.matched, 2, "{page:?}");
        assert_eq!(page.records[0].level, "WARN");
        assert!(page.records[1].message.starts_with("recordings recovered"));
        assert_eq!(page.days[0].problems, 1);
    }
}
