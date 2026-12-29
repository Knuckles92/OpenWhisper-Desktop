//! Rotating application log and the reader behind Help > View Logs.
//!
//! Records use OpenWhisper's format, `2026-12-27 13:05:09,123 - LEVEL - area - message`. Lines that
//! do not start a record (a traceback, a wrapped message) belong to the record above them.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::error::{PlatformError, PlatformResult};

/// Size at which the log rotates (`config.LOG_MAX_BYTES`).
pub const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Rotated files kept beside the active one (`config.LOG_BACKUP_COUNT`).
pub const LOG_BACKUP_COUNT: usize = 3;
/// Most records one read returns; exports are never cut.
pub const MAX_VIEW_RECORDS: usize = 2_000;

/// Appends to a log file and rotates it to `.1`, `.2`, … when it is full.
#[derive(Clone)]
pub struct RotatingLog {
    inner: Arc<Mutex<Rotating>>,
}

struct Rotating {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    max_bytes: u64,
}

impl RotatingLog {
    pub fn open(path: &Path, max_bytes: u64) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            inner: Arc::new(Mutex::new(Rotating {
                path: path.to_path_buf(),
                file: Some(file),
                size,
                max_bytes,
            })),
        })
    }
}

impl Rotating {
    fn rotate(&mut self) -> io::Result<()> {
        // Windows cannot rename an open file.
        self.file = None;
        for n in (1..LOG_BACKUP_COUNT).rev() {
            let from = backup_path(&self.path, n);
            if from.is_file() {
                fs::rename(from, backup_path(&self.path, n + 1))?;
            }
        }
        fs::rename(&self.path, backup_path(&self.path, 1))
    }
}

impl Write for RotatingLog {
    /// One call carries one whole record, so a record is never split across files.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut log = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if log.size > 0 && log.size + buf.len() as u64 > log.max_bytes {
            // Another program may hold the file. Keep writing to it rather than lose records.
            let _ = log.rotate();
        }
        if log.file.is_none() {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log.path)?;
            log.size = file.metadata()?.len();
            log.file = Some(file);
        }
        if let Some(file) = log.file.as_mut() {
            file.write_all(buf)?;
        }
        log.size += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn backup_path(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

mod privacy;
mod review;
pub use privacy::{Kind, KnownNames};
pub use review::{LogReview, Preview, ReviewOptions, ReviewStore, save_review};

const VIEW_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct LogFilter {
    /// Single day for previous clients, or "latest" on first open.
    pub day: String,
    pub days: Vec<String>,
    /// "warnings" includes errors. "warnings_only" excludes them.
    pub level: String,
    pub search: String,
    pub crash: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct LogRecord {
    pub day: String,
    pub time: String,
    pub level: String,
    pub area: String,
    pub message: String,
    pub raw: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct LogDay {
    pub day: String,
    pub records: usize,
    pub problems: usize,
    pub warnings: usize,
    pub errors: usize,
    pub bytes: usize,
    pub problem_bytes: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct LogPage {
    /// Newest first. The viewer displays them chronologically and scrolls to the end.
    pub records: Vec<LogRecord>,
    pub matched: usize,
    pub bytes: usize,
    pub days: Vec<LogDay>,
    pub truncated: bool,
    pub crash_bytes: usize,
    pub crash_count: usize,
    pub crash_text: Option<String>,
}

fn is_error(level: &str) -> bool {
    matches!(level, "ERROR" | "CRITICAL")
}
fn is_warning(level: &str) -> bool {
    matches!(level, "WARN" | "WARNING")
}

// Parse the ASCII prefix without decoding a potentially large traceback.
fn header(line: &[u8]) -> Option<(&str, &str)> {
    let prefix = line.get(..26)?;
    for (byte, expected) in prefix.iter().zip(b"0000-00-00 00:00:00,000 - ") {
        if (*expected == b'0' && !byte.is_ascii_digit()) || (*expected != b'0' && byte != expected)
        {
            return None;
        }
    }
    let rest = &line[26..];
    let n = rest.iter().take_while(|c| c.is_ascii_uppercase()).count();
    let level = if rest[n..].starts_with(b" - ") {
        std::str::from_utf8(&rest[..n]).ok()?
    } else {
        ""
    };
    Some((std::str::from_utf8(&prefix[..10]).ok()?, level))
}

fn area(logger: &str) -> String {
    let name = logger.replace("::", ".");
    for (prefix, area) in [
        ("services.runtime.transcription", "Dictation"),
        ("services.runtime.meeting", "Meetings"),
        ("services.runtime.models", "Speech"),
        ("services.runtime.remote", "Remote"),
        ("services.speech", "Speech"),
        ("services.local_asr", "Speech"),
        ("transcriber", "Speech"),
        ("services.audio", "Recorder"),
        ("services.storage", "Storage"),
        ("services.remote_asr", "Remote"),
        ("services.remote_history", "Remote"),
        ("services.remote_records", "Remote"),
        ("services.update", "Updates"),
        ("services.ai", "AI"),
        ("services.cleanup", "Cleanup"),
        ("services.input", "Shortcuts"),
        ("services.actions", "Actions"),
        ("services.automation", "Automation"),
        ("services.agent_api", "Agents"),
        ("services.agent_mcp", "Agents"),
        ("services.plugins", "Plugins"),
        ("services.walkthrough", "Walkthrough"),
        ("services", "App"),
        ("meeting", "Meetings"),
        ("ui_qt", "Window"),
        ("root", "App"),
        ("__main__", "App"),
        ("ow_audio", "Recorder"),
        ("ow_db", "Storage"),
        ("ow_remote", "Remote"),
        ("ow_meeting", "Meetings"),
        ("ow_engine", "Speech"),
        ("ow_walkthrough", "Walkthrough"),
        ("ow_ai", "AI"),
        ("ow_automation", "Automation"),
        ("ow_platform.hotkeys", "Shortcuts"),
        ("openwhisper_app_lib", "App"),
    ] {
        if name == prefix
            || name
                .strip_prefix(prefix)
                .is_some_and(|s| s.starts_with('.'))
        {
            return area.into();
        }
    }
    name.split('.').next().unwrap_or_default().into()
}

fn display(raw: &[u8]) -> LogRecord {
    let (day, level) = header(raw).unwrap_or_default();
    let text = String::from_utf8_lossy(raw);
    let body = text.trim_end_matches(['\r', '\n']);
    let (clock, logger, message) = body
        .get(26..)
        .filter(|_| !level.is_empty())
        .and_then(|s| s.split_once(" - "))
        .and_then(|(_, rest)| rest.split_once(" - "))
        .map_or(("", "", body), |(logger, message)| {
            (&body[11..19], logger, message)
        });
    LogRecord {
        day: day.into(),
        time: clock.into(),
        level: level.into(),
        area: area(logger),
        message: message.into(),
        raw: text.into_owned(),
    }
}

fn retained(path: &Path) -> Vec<PathBuf> {
    let prefix = format!(
        "{}.",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let mut files = Vec::new();
    if let Some(parent) = path.parent()
        && let Ok(list) = fs::read_dir(parent)
    {
        for entry in list.flatten() {
            if let Some(n) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(&prefix))
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u64>().ok())
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                files.push((n, entry.path()));
            }
        }
    }
    files.sort_unstable_by_key(|(n, _)| std::cmp::Reverse(*n));
    files
        .into_iter()
        .map(|(_, file)| file)
        .chain([path.to_owned()])
        .collect()
}

fn crash_path(path: &Path) -> PathBuf {
    let crash = path.with_extension("crash.log");
    if crash.is_file() {
        crash
    } else {
        path.with_file_name("crash.log")
    }
}

/// Preserve bytes, CRLF and unheaded lines, even across a rotation boundary.
fn visit_records(path: &Path, mut visit: impl FnMut(&[u8])) {
    let mut line = Vec::new();
    let mut record = Vec::new();
    for file in retained(path) {
        let Ok(file) = File::open(file) else { continue };
        let mut stream = BufReader::new(file);
        loop {
            line.clear();
            let Ok(n) = stream.read_until(b'\n', &mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            if !record.is_empty() && header(&line).is_some() {
                visit(&record);
                record.clear();
            }
            record.extend_from_slice(&line);
        }
    }
    if !record.is_empty() {
        visit(&record);
    }
}

fn includes(filter: &LogFilter, day: &str, level: &str, raw: &[u8], needle: &str) -> bool {
    (filter.day.is_empty() || filter.day == day)
        && (filter.days.is_empty() || filter.days.iter().any(|d| d == day))
        && match filter.level.as_str() {
            "errors" => is_error(level),
            "warnings_only" => is_warning(level),
            "warnings" => is_warning(level) || is_error(level),
            _ => true,
        }
        && (needle.is_empty() || String::from_utf8_lossy(raw).to_lowercase().contains(needle))
}

/// A viewer keeps just the last page, while a review retains every matching
/// record. Both paths count and filter the same original bytes.
fn matching(path: &Path, filter: &LogFilter, mut page: Option<&mut LogPage>) -> Vec<Vec<u8>> {
    let mut days = BTreeMap::<String, LogDay>::new();
    let latest = filter.day == "latest";
    let mut filter = filter.clone();
    if latest {
        filter.day.clear();
    }
    let needle = filter.search.trim().to_lowercase();
    let mut kept = VecDeque::new();
    let mut size = 0;
    visit_records(path, |raw| {
        let (day, level) = header(raw).unwrap_or_default();
        if page.is_some() && !day.is_empty() {
            if !days.contains_key(day) {
                days.insert(day.to_owned(), LogDay::default());
            }
            let info = days.get_mut(day).unwrap();
            info.records += 1;
            info.bytes += raw.len();
            info.errors += usize::from(is_error(level));
            info.warnings += usize::from(is_warning(level));
            if is_error(level) || is_warning(level) {
                info.problems += 1;
                info.problem_bytes += raw.len();
            }
        }
        if filter.crash {
            return;
        }
        if latest && day > filter.day.as_str() {
            filter.day = day.into();
            kept.clear();
            size = 0;
            if let Some(p) = page.as_deref_mut() {
                p.bytes = 0;
                p.matched = 0;
                p.truncated = false;
            }
        }
        if !includes(&filter, day, level, raw, &needle) {
            return;
        }
        if let Some(p) = page.as_deref_mut() {
            p.bytes += raw.len();
            p.matched += 1;
            size += raw.len();
            kept.push_back(raw[raw.len().saturating_sub(VIEW_BYTES)..].to_vec());
            while kept.len() > MAX_VIEW_RECORDS || (size > VIEW_BYTES && kept.len() > 1) {
                size -= kept.pop_front().unwrap().len();
            }
            size = size.min(VIEW_BYTES);
            p.truncated = p.matched != kept.len() || p.bytes > size;
        } else {
            kept.push_back(raw.to_vec());
        }
    });
    if let Some(p) = page {
        p.days = days
            .into_iter()
            .rev()
            .map(|(day, stats)| LogDay { day, ..stats })
            .collect();
    }
    kept.into()
}

#[must_use]
pub fn read_logs(path: &Path, filter: &LogFilter) -> LogPage {
    let mut page = LogPage::default();
    let records = matching(path, filter, Some(&mut page));
    if let Ok(file) = File::open(crash_path(path)) {
        let mut line = vec![];
        let mut tail = VecDeque::<u8>::new();
        let mut stream = BufReader::new(file);
        loop {
            line.clear();
            let Ok(n) = stream.read_until(b'\n', &mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            page.crash_bytes += n;
            if line.starts_with(b"Fatal Python error:")
                || line.starts_with(b"Windows fatal exception:")
            {
                page.crash_count += 1;
            }
            if filter.crash {
                tail.extend(&line[n.saturating_sub(VIEW_BYTES)..]);
                let excess = tail.len().saturating_sub(VIEW_BYTES);
                tail.drain(..excess);
            }
        }
        if filter.crash {
            page.bytes = page.crash_bytes;
            page.truncated = page.bytes > VIEW_BYTES;
            let bytes = tail.make_contiguous();
            let from = if page.truncated {
                bytes
                    .iter()
                    .position(|b| *b == b'\n')
                    .filter(|i| i + 1 < bytes.len())
                    .map_or(0, |i| i + 1)
            } else {
                0
            };
            page.crash_text = Some(String::from_utf8_lossy(&bytes[from..]).into_owned());
        }
    }
    page.records = records.iter().rev().map(|r| display(r)).collect();
    page
}

fn export_records(
    path: &Path,
    filter: &LogFilter,
    include_crash: bool,
) -> Result<Vec<Vec<u8>>, String> {
    let mut records = if filter.crash {
        vec![]
    } else {
        matching(path, filter, None)
    };
    if (filter.crash || include_crash)
        && let Ok(bytes) = fs::read(crash_path(path))
        && !bytes.is_empty()
    {
        if let Some(last) = records.last_mut()
            && !last.ends_with(b"\n")
        {
            last.push(b'\n');
        }
        let gap = if records.is_empty() { "" } else { "\n" };
        records.push(format!("{gap}=== Crash log (openwhisper.crash.log) ===\n").into_bytes());
        records.extend(bytes.split_inclusive(|b| *b == b'\n').map(<[u8]>::to_vec));
    }
    if records.is_empty() {
        return Err("There is nothing left to export. Refresh and try again.".into());
    }
    Ok(records)
}

/// Complete, unredacted records for a local date, in file order. The explicit
/// CLI export preserves the original bytes, including continuation lines.
pub fn raw_day_records(path: &Path, day: &str) -> Vec<Vec<u8>> {
    let filter = LogFilter {
        day: day.to_owned(),
        ..Default::default()
    };
    matching(path, &filter, None)
}

/// All matching records as text, oldest first. `home` is written as `~`, so a log shared for help
/// does not carry the account name.
pub fn export_text(path: &Path, filter: &LogFilter, home: Option<&Path>) -> PlatformResult<String> {
    let records = export_records(path, filter, false).map_err(PlatformError::InvalidInput)?;
    let mut text = String::from_utf8_lossy(&records.concat()).into_owned();
    if let Some(home) = home
        .and_then(Path::to_str)
        .map(|h| h.trim_end_matches(['/', '\\']))
        .filter(|h| h.len() > 3)
    {
        // Debug output doubles backslashes; URLs and some tools use forward slashes.
        for spelling in [
            home.replace('\\', "\\\\"),
            home.to_owned(),
            home.replace('\\', "/"),
        ] {
            text = text.replace(&spelling, "~");
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(day: &str, level: &str, message: &str) -> String {
        format!("{day} 13:05:09,123 - {level} - ow_audio::recorder - {message}\n")
    }

    #[test]
    fn rotation_keeps_whole_records_and_a_bounded_number_of_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("logs/openwhisper.log");
        let one = line("2026-12-27", "INFO", "started");
        let mut log = RotatingLog::open(&path, one.len() as u64 * 2).unwrap();
        for _ in 0..12 {
            log.write_all(one.as_bytes()).unwrap();
        }
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 4);
        // Four files of two records each remain.
        assert_eq!(read_logs(&path, &LogFilter::default()).matched, 8);
    }

    #[test]
    fn reading_filters_by_day_level_and_words_and_keeps_wrapped_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("openwhisper.log");
        let text = [
            line("2026-12-26", "INFO", "opened"),
            line("2026-12-27", "WARN", "microphone é lost"),
            "  caused by: device - removed\n".to_owned(),
            line("2026-12-27", "ERROR", "engine failed - code 3"),
        ]
        .concat();
        fs::write(&path, text).unwrap();

        let all = read_logs(&path, &LogFilter::default());
        assert_eq!(all.records[0].message, "engine failed - code 3");
        assert_eq!(all.days[0].day, "2026-12-27");
        assert_eq!(all.days[0].records, 2);
        assert_eq!(all.days[0].problems, 2);
        assert_eq!((all.days[0].warnings, all.days[0].errors), (1, 1));
        let filter = |day: &str, level: &str, search: &str| LogFilter {
            day: day.into(),
            level: level.into(),
            search: search.into(),
            ..Default::default()
        };
        assert_eq!(read_logs(&path, &filter("2026-12-26", "", "")).matched, 1);
        assert_eq!(read_logs(&path, &filter("", "errors", "")).matched, 1);
        let warned = read_logs(&path, &filter("", "warnings", "REMOVED"));
        assert_eq!(warned.matched, 1);
        assert!(warned.records[0].message.contains("\n  caused by"));
    }

    #[test]
    fn exports_hide_the_home_folder_and_refuse_an_empty_result() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("openwhisper.log");
        let home = Path::new(r"C:\Users\Sample Person");
        fs::write(
            &path,
            line(
                "2026-12-27",
                "INFO",
                r#"C:\Users\Sample Person\a "C:\\Users\\Sample Person\\b" C:/Users/Sample Person/c"#,
            ),
        )
        .unwrap();
        let text = export_text(&path, &LogFilter::default(), Some(home)).unwrap();
        assert!(!text.contains("Sample Person"), "{text}");
        assert!(text.contains(r"~\a") && text.contains("~/c"));

        let none = LogFilter {
            search: "nothing like this".into(),
            ..Default::default()
        };
        assert!(export_text(&path, &none, None).is_err());
    }
}
