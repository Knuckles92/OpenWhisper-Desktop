//! Capture folder layout, atomic JSON/file publication, and walkthrough manifest v1 persistence.
//!
//! Everything lives under `<data_root>/captures/`:
//! - One folder per walkthrough named `YYYY-MM-DD_HH-MM-SS` (with `-2`, `-3`, ... on same-second collisions)
//! - Standalone screenshots under `captures/screenshots/YYYY-MM-DD_HH-MM-SS.png`
//! - Local regular files only; path traversal and symlinks are always refused.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, SecondsFormat, TimeZone};
use ow_core::WalkthroughSettings;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{Result, WalkthroughError};

/// Folder under the application data root holding walkthroughs and loose screenshots.
pub const CAPTURES_FOLDER: &str = "captures";
/// Subfolder under `captures` holding screenshots taken outside a walkthrough.
pub const SCREENSHOTS_FOLDER: &str = "screenshots";
/// Finished Markdown walkthrough filename.
pub const MARKDOWN_NAME: &str = "walkthrough.md";
/// Finished PDF walkthrough filename.
pub const PDF_NAME: &str = "walkthrough.pdf";
/// Finished Word (.docx) walkthrough filename.
pub const DOCX_NAME: &str = "walkthrough.docx";
/// Persisted JSON manifest filename.
pub const MANIFEST_NAME: &str = "walkthrough.json";
/// Backup of original manifest created on first Review save.
pub const ORIGINAL_MANIFEST_NAME: &str = "walkthrough.original.json";
/// Crash-recovery checkpoint metadata filename.
pub const DRAFT_NAME: &str = "draft.json";
/// Preserved recording WAV filename.
pub const AUDIO_NAME: &str = "audio.wav";
/// Retention preferences file under the captures root.
pub const PREFERENCES_NAME: &str = "retention.json";
/// Monotonic walkthrough counter file under the captures root.
pub const COUNTER_NAME: &str = "counter.json";
/// Latest AI write-up Markdown filename.
pub const WRITE_UP_MARKDOWN_NAME: &str = "write-up.md";
/// Latest AI write-up PDF filename.
pub const WRITE_UP_PDF_NAME: &str = "write-up.pdf";
/// Latest AI write-up Word (.docx) filename.
pub const WRITE_UP_DOCX_NAME: &str = "write-up.docx";

/// Default walkthrough title when none is configured.
pub const TITLE: &str = "Walkthrough";
/// Current manifest schema version.
pub const MANIFEST_VERSION: u32 = 1;
/// Maximum allowed JSON metadata size (8 MiB).
pub const MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;

/// Fixed files recognized inside a walkthrough folder (for safe deletion / discard).
pub const FIXED_WALKTHROUGH_FILES: &[&str] = &[
    DRAFT_NAME,
    AUDIO_NAME,
    MANIFEST_NAME,
    MARKDOWN_NAME,
    PDF_NAME,
    DOCX_NAME,
    WRITE_UP_MARKDOWN_NAME,
    WRITE_UP_PDF_NAME,
    WRITE_UP_DOCX_NAME,
    ORIGINAL_MANIFEST_NAME,
];

fn folder_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2}(?:-\d+)?$").expect("valid folder regex")
    })
}

fn shot_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^shot-[1-9]\d*\.png$").expect("valid shot regex"))
}

fn resumed_audio_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^audio-[0-9a-f]{32}\.wav$").expect("valid resumed audio regex"))
}

fn earlier_write_up_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^write-up-([1-9]\d*)\.(?:md|pdf|docx)$").expect("valid earlier write-up regex")
    })
}

/// Returns whether `name` matches a walkthrough capture folder name (`YYYY-MM-DD_HH-MM-SS[-N]`).
#[must_use]
pub fn is_valid_folder_name(name: &str) -> bool {
    folder_re().is_match(name)
}

/// Returns whether `name` matches a walkthrough screenshot filename (`shot-1.png`, etc.).
#[must_use]
pub fn is_valid_shot_name(name: &str) -> bool {
    shot_re().is_match(name)
}

/// Returns whether `name` matches a resumed-draft audio filename (`audio-<32 hex>.wav`).
#[must_use]
pub fn is_valid_resumed_audio_name(name: &str) -> bool {
    resumed_audio_re().is_match(name)
}

/// Returns the version number if `name` is an earlier write-up file (`write-up-N.{md,pdf,docx}`).
#[must_use]
pub fn earlier_write_up_version(name: &str) -> Option<u32> {
    earlier_write_up_re()
        .captures(name)
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
}

/// Returns whether `name` is one of the fixed walkthrough filenames.
#[must_use]
pub fn is_fixed_walkthrough_file(name: &str) -> bool {
    FIXED_WALKTHROUGH_FILES.contains(&name)
}

/// Active captures root directory under `data_root`.
#[must_use]
pub fn captures_root(data_root: &Path) -> PathBuf {
    data_root.join(CAPTURES_FOLDER)
}

/// Normalize CRLF/CR line endings to LF and strip surrounding whitespace.
#[must_use]
pub fn tidy_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

/// Compute `path` relative to `folder` using forward slashes, or `None` if outside `folder`.
#[must_use]
pub fn relative_posix(path: &Path, folder: &Path) -> Option<String> {
    let abs_path = absolutize_lexical(path);
    let abs_folder = absolutize_lexical(folder);
    let rel = abs_path.strip_prefix(&abs_folder).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Lexical path absolutization without requiring the path to already exist on disk.
pub(crate) fn absolutize_lexical(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Create and atomically claim a capture folder for a walkthrough started at `started_at`.
///
/// Produces `<root>/YYYY-MM-DD_HH-MM-SS`, or `-2`, `-3`, ... on collision.
pub fn new_capture_folder(root: &Path, started_at: DateTime<Local>) -> Result<PathBuf> {
    new_capture_folder_naive(root, started_at.naive_local())
}

/// Deterministic variant of [`new_capture_folder`] taking a `NaiveDateTime`.
pub fn new_capture_folder_naive(root: &Path, started_at: NaiveDateTime) -> Result<PathBuf> {
    fs::create_dir_all(root)?;
    let stem = started_at.format("%Y-%m-%d_%H-%M-%S").to_string();
    let first = root.join(&stem);
    match fs::create_dir(&first) {
        Ok(()) => return Ok(first),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    for number in 2u32.. {
        let candidate = root.join(format!("{stem}-{number}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Err(WalkthroughError::invalid_input(
        "exhausted capture folder names",
    ))
}

/// Return a free path for a standalone screenshot taken at `taken_at`.
///
/// Creates `<root>/screenshots/` if needed, without creating the PNG file itself.
pub fn new_screenshot_path(root: &Path, taken_at: DateTime<Local>) -> Result<PathBuf> {
    new_screenshot_path_naive(root, taken_at.naive_local())
}

/// Deterministic variant of [`new_screenshot_path`] taking a `NaiveDateTime`.
pub fn new_screenshot_path_naive(root: &Path, taken_at: NaiveDateTime) -> Result<PathBuf> {
    let folder = root.join(SCREENSHOTS_FOLDER);
    fs::create_dir_all(&folder)?;
    let stem = taken_at.format("%Y-%m-%d_%H-%M-%S").to_string();
    let first = folder.join(format!("{stem}.png"));
    if !first.exists() {
        return Ok(first);
    }
    for number in 2u32.. {
        let candidate = folder.join(format!("{stem}-{number}.png"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(WalkthroughError::invalid_input(
        "exhausted screenshot filenames",
    ))
}

/// Validate that `name` refers to a local regular file directly inside `folder` (no symlinks or traversal).
pub fn local_file(folder: &Path, name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
    {
        return Err(WalkthroughError::invalid_input(
            "Invalid walkthrough filename",
        ));
    }
    if is_symlink(folder) {
        return Err(WalkthroughError::invalid_input(format!(
            "Missing or unsafe walkthrough file: {name}"
        )));
    }
    let path = folder.join(name);
    if is_symlink(&path) || !path.is_file() {
        return Err(WalkthroughError::invalid_input(format!(
            "Missing or unsafe walkthrough file: {name}"
        )));
    }
    Ok(path)
}

/// Returns true if `path` is a symbolic link (safe across platforms, false if missing).
#[must_use]
pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Read a JSON object from `path`, refusing symlinks and files larger than 8 MiB.
pub fn read_json_value(path: &Path) -> Result<serde_json::Value> {
    if is_symlink(path) {
        return Err(WalkthroughError::invalid_input(
            "Unsafe or oversized walkthrough metadata",
        ));
    }
    let meta = fs::metadata(path)?;
    if meta.len() > MAX_METADATA_BYTES {
        return Err(WalkthroughError::invalid_input(
            "Unsafe or oversized walkthrough metadata",
        ));
    }
    let raw = fs::read_to_string(path)?;
    let value: serde_json::Value = serde_json::from_str(&raw)?;
    if !value.is_object() {
        return Err(WalkthroughError::invalid_input(
            "Walkthrough metadata must be an object",
        ));
    }
    Ok(value)
}

/// Preserve previous screenshots when the user undoes, reorders or annotates
/// steps. Never reuse a filename still referenced by an older write-up.
pub fn save_frame(folder: &Path, first: u32, bytes: &[u8]) -> Result<PathBuf> {
    let mut staged = tempfile::Builder::new()
        .prefix(".shot-")
        .tempfile_in(folder)?;
    staged.write_all(bytes)?;
    for i in first.max(1)..=u32::MAX {
        let path = folder.join(format!("shot-{i}.png"));
        match staged.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => staged = err.file,
            Err(err) => return Err(err.error.into()),
        }
    }
    Err(WalkthroughError::invalid_input("Too many screenshots"))
}

/// Atomically write bytes to `path` via a temp file in `path.parent()` + `sync_all` + rename.
pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| WalkthroughError::invalid_input("target path has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".checkpoint-")
        .tempfile_in(parent)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// Atomically serialize `value` as pretty JSON (2-space indent, LF line endings) to `path`.
pub fn atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut buf = Vec::new();
    serde_json::to_writer_pretty(&mut buf, value)?;
    // Ensure LF-only line endings.
    if buf.contains(&b'\r') {
        buf.retain(|&b| b != b'\r');
    }
    atomic_write_bytes(path, &buf)
}

/// Atomically replace or remove a group of files in `folder` from `stage`, rolling back on failure.
pub fn publish_files(stage: &Path, folder: &Path, names: &[&str], remove: &[&str]) -> Result<()> {
    let previous = stage.join(".previous");
    fs::create_dir_all(&previous)?;
    let mut existed = HashSet::new();
    for &name in names.iter().chain(remove.iter()) {
        let target = folder.join(name);
        if target.exists() || is_symlink(&target) {
            let source = local_file(folder, name)?;
            fs::copy(&source, previous.join(name))?;
            existed.insert(name.to_owned());
        }
    }

    let mut published: Vec<&str> = Vec::new();
    let mut removed: Vec<&str> = Vec::new();

    let result: Result<()> = (|| {
        for &name in remove {
            if existed.contains(name) {
                fs::remove_file(folder.join(name))?;
                removed.push(name);
            }
        }
        for &name in names {
            replace_file(&stage.join(name), &folder.join(name))?;
            published.push(name);
        }
        Ok(())
    })();

    if let Err(err) = result {
        for &name in published.iter().chain(removed.iter()).rev() {
            if existed.contains(name) {
                let _ = replace_file(&previous.join(name), &folder.join(name));
            } else {
                let _ = fs::remove_file(folder.join(name));
            }
        }
        return Err(err);
    }

    Ok(())
}

/// Cross-platform atomic-ish file replacement (handles Windows `rename` over existing file).
pub(crate) fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        match fs::rename(from, to) {
            Ok(()) => Ok(()),
            Err(_) => {
                if to.exists() {
                    fs::remove_file(to)?;
                }
                fs::rename(from, to)
            }
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

/// Write a UTF-8 file with LF line endings.
pub(crate) fn write_utf8_lf(path: &Path, content: &str) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    let normalized = content.replace("\r\n", "\n");
    file.write_all(normalized.as_bytes())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Walkthrough Document Model & Manifest Persistence
// ---------------------------------------------------------------------------

/// What was said up to one kept screenshot, or trailing speech after the last screenshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Transcript text for this section (may be empty).
    pub text: String,
    /// Path to the PNG screenshot closing this section (`None` for trailing speech or omitted shot).
    pub shot: Option<PathBuf>,
    /// Seconds into the recording when the screenshot was kept.
    pub kept_at_s: Option<f64>,
    /// A screenshot omitted during Review; kept so the edit is reversible.
    pub omitted: Option<PathBuf>,
    /// Notes held via "Hold for note" for the AI write-up only (never rendered in spoken docs).
    #[serde(default)]
    pub notes: Vec<String>,
    /// Optional custom caption override for this section's screenshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl Section {
    /// Create a section with text and an optional screenshot + timestamp.
    #[must_use]
    pub fn new(text: impl Into<String>, shot: Option<PathBuf>, kept_at_s: Option<f64>) -> Self {
        Self {
            text: text.into(),
            shot,
            kept_at_s,
            omitted: None,
            notes: Vec::new(),
            caption: None,
        }
    }
}

/// One recorded walkthrough's sections in spoken/review order.
#[derive(Debug, Clone, PartialEq)]
pub struct Walkthrough {
    /// Local start timestamp with UTC offset.
    pub started_at: DateTime<FixedOffset>,
    /// Total recording length in seconds.
    pub duration_s: f64,
    /// Ordered sections (each screenshot closes a section; optional trailing section without shot).
    pub sections: Vec<Section>,
    /// Monotonic user-facing reference number (`1` -> `"W-001"`), if assigned.
    pub number: Option<u64>,
    /// Optional custom walkthrough title override stored in manifest.
    pub title: Option<String>,
}

impl Walkthrough {
    /// Construct a walkthrough using the current local timezone offset for `started_at`.
    #[must_use]
    pub fn new(
        started_at: DateTime<FixedOffset>,
        duration_s: f64,
        sections: Vec<Section>,
        number: Option<u64>,
    ) -> Self {
        Self {
            started_at,
            duration_s,
            sections,
            number,
            title: None,
        }
    }

    /// Count of currently included screenshots.
    #[must_use]
    pub fn included_shot_count(&self) -> usize {
        self.sections.iter().filter(|s| s.shot.is_some()).count()
    }

    /// Human-friendly reference code (`"W-001"`), or empty string if unnumbered.
    #[must_use]
    pub fn formatted_ref(&self) -> String {
        match self.number {
            Some(n) if n >= 1 => format!("W-{n:03}"),
            _ => String::new(),
        }
    }
}

/// Document formatting preferences controlling header, captions, and optional step numbering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentFormat {
    /// Heading text; empty omits the title block.
    pub title: String,
    /// Line showing date, duration, and screenshot count.
    pub details: bool,
    /// Explanatory line saying what the document is and how to read it.
    pub about: bool,
    /// Caption (`Screenshot N · M:SS`) under each screenshot.
    pub captions: bool,
    /// Optional explicit `Step N` headings/badges on sections with screenshots.
    #[serde(default)]
    pub step_numbers: bool,
}

impl Default for DocumentFormat {
    fn default() -> Self {
        Self {
            title: TITLE.to_owned(),
            details: true,
            about: true,
            captions: true,
            step_numbers: false,
        }
    }
}

impl DocumentFormat {
    /// Build a [`DocumentFormat`] from `ow-core`'s [`WalkthroughSettings`].
    #[must_use]
    pub fn from_settings(settings: &WalkthroughSettings) -> Self {
        Self {
            title: settings.walkthrough_title.clone(),
            details: settings.walkthrough_show_details,
            about: settings.walkthrough_show_about,
            captions: settings.walkthrough_show_captions,
            step_numbers: false,
        }
    }
}

/// Resolve walkthrough document formatting and explicit page size from a raw settings JSON snapshot.
///
/// Mirrors `services/walkthrough/finish.py:document_settings`:
/// - `walkthrough_title`: trimmed string (empty `""` omits heading); non-string defaults to `"Walkthrough"`
/// - `walkthrough_show_details`, `walkthrough_show_about`, `walkthrough_show_captions`: strict JSON bools defaulting to `true`
/// - `walkthrough_page_size`: exact `"letter"` -> `Some(Letter)`, `"a4"` -> `Some(A4)`, anything else -> `None` (locale automatic)
#[must_use]
pub fn document_settings(
    settings: &serde_json::Value,
) -> (DocumentFormat, Option<ow_core::WalkthroughPageSize>) {
    let obj = settings.as_object();
    let title = match obj.and_then(|m| m.get("walkthrough_title")) {
        Some(serde_json::Value::String(s)) => s.trim().to_owned(),
        _ => TITLE.to_owned(),
    };
    let read_bool = |key: &str| -> bool {
        obj.and_then(|m| m.get(key))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
    };
    let page_size = match obj
        .and_then(|m| m.get("walkthrough_page_size"))
        .and_then(serde_json::Value::as_str)
    {
        Some("letter") => Some(ow_core::WalkthroughPageSize::Letter),
        Some("a4") => Some(ow_core::WalkthroughPageSize::A4),
        _ => None,
    };
    (
        DocumentFormat {
            title,
            details: read_bool("walkthrough_show_details"),
            about: read_bool("walkthrough_show_about"),
            captions: read_bool("walkthrough_show_captions"),
            step_numbers: false,
        },
        page_size,
    )
}

/// Optional visual styling parsed from a write-up's front-matter look block.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Look {
    /// CSS color name or `#RRGGBB` for body text; empty keeps default.
    #[serde(default)]
    pub text_color: String,
    /// CSS color name or `#RRGGBB` for headings; empty inherits `text_color`.
    #[serde(default)]
    pub heading_color: String,
    /// Preferred font family; empty keeps default.
    #[serde(default)]
    pub font: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestSectionJson {
    text: String,
    shot: Option<String>,
    kept_at_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    omitted_shot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    caption: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestJson {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    started_at: String,
    duration_s: f64,
    sections: Vec<ManifestSectionJson>,
}

fn shot_name_for_manifest(shot: Option<&Path>, folder: &Path) -> Option<String> {
    let path = shot?;
    Some(
        relative_posix(path, folder)
            .unwrap_or_else(|| absolutize_lexical(path).to_string_lossy().into_owned()),
    )
}

/// Write `folder/walkthrough.json` atomically.
pub fn write_manifest(walkthrough: &Walkthrough, folder: &Path) -> Result<PathBuf> {
    let mut sections = Vec::new();
    for section in &walkthrough.sections {
        let tidied = tidy_text(&section.text);
        if section.shot.is_none()
            && section.omitted.is_none()
            && tidied.is_empty()
            && section.notes.is_empty()
        {
            continue;
        }
        sections.push(ManifestSectionJson {
            text: tidied,
            shot: shot_name_for_manifest(section.shot.as_deref(), folder),
            kept_at_s: section.kept_at_s,
            omitted_shot: shot_name_for_manifest(section.omitted.as_deref(), folder),
            notes: section.notes.clone(),
            caption: section.caption.clone(),
        });
    }

    let manifest = ManifestJson {
        version: MANIFEST_VERSION,
        number: walkthrough.number,
        title: walkthrough
            .title
            .as_ref()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
        started_at: walkthrough
            .started_at
            .to_rfc3339_opts(SecondsFormat::Secs, false),
        duration_s: walkthrough.duration_s,
        sections,
    };

    let path = folder.join(MANIFEST_NAME);
    atomic_json(&path, &manifest)?;
    Ok(path)
}

fn validate_seconds(value: f64) -> Result<f64> {
    if !value.is_finite() || value < 0.0 {
        return Err(WalkthroughError::invalid_input("Invalid walkthrough time"));
    }
    Ok(value)
}

pub(crate) fn validate_shot_file(
    folder: &Path,
    name: Option<&str>,
    required: bool,
) -> Result<Option<PathBuf>> {
    let Some(name) = name else {
        return Ok(None);
    };
    if !is_valid_shot_name(name) {
        return Err(WalkthroughError::invalid_input("Invalid screenshot name"));
    }
    match local_file(folder, name) {
        Ok(path) => Ok(Some(path)),
        Err(_) if !required => Ok(None),
        Err(err) => Err(err),
    }
}

/// Parse an ISO-8601 timestamp with or without timezone offset (naive uses local offset).
pub fn parse_timestamp(raw: &str) -> Result<DateTime<FixedOffset>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt);
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f") {
        let local = Local
            .from_local_datetime(&naive)
            .earliest()
            .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough timestamp"))?;
        return Ok(local.fixed_offset());
    }
    Err(WalkthroughError::invalid_input(format!(
        "Invalid walkthrough timestamp: {raw}"
    )))
}

/// Load and validate `folder/walkthrough.json`.
pub fn load_document(folder: &Path) -> Result<Walkthrough> {
    let value = read_json_value(&folder.join(MANIFEST_NAME))?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if version != u64::from(MANIFEST_VERSION) {
        return Err(WalkthroughError::invalid_input(
            "Unsupported walkthrough version",
        ));
    }

    let raw_sections = value
        .get("sections")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| WalkthroughError::invalid_input("Walkthrough manifest missing sections"))?;

    let mut sections = Vec::with_capacity(raw_sections.len());
    for item in raw_sections {
        let obj = item
            .as_object()
            .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough section"))?;
        let text = obj
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| WalkthroughError::invalid_input("Invalid section text"))?
            .to_owned();

        let shot_name = match obj.get("shot") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.as_str()),
            _ => return Err(WalkthroughError::invalid_input("Invalid screenshot name")),
        };
        let shot = validate_shot_file(folder, shot_name, true)?;

        let omitted_name = match obj.get("omitted_shot") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.as_str()),
            _ => return Err(WalkthroughError::invalid_input("Invalid screenshot name")),
        };
        let omitted_path = validate_shot_file(folder, omitted_name, false)?;

        let kept_at_s = match obj.get("kept_at_s") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => {
                let s = v
                    .as_f64()
                    .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough time"))?;
                Some(validate_seconds(s)?)
            }
        };

        let mut notes = Vec::new();
        if let Some(raw_notes) = obj.get("notes") {
            let arr = raw_notes
                .as_array()
                .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough notes"))?;
            for note in arr {
                let s = note
                    .as_str()
                    .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough notes"))?;
                notes.push(s.to_owned());
            }
        }

        let caption = obj
            .get("caption")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);

        let omitted = if shot.is_some() { None } else { omitted_path };
        sections.push(Section {
            text,
            shot,
            kept_at_s,
            omitted,
            notes,
            caption,
        });
    }

    let started_raw = value
        .get("started_at")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| WalkthroughError::invalid_input("Missing started_at in manifest"))?;
    let started_at = parse_timestamp(started_raw)?;

    let duration_raw = value
        .get("duration_s")
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| WalkthroughError::invalid_input("Invalid walkthrough time"))?;
    let duration_s = validate_seconds(duration_raw)?;

    let number = value
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .filter(|&n| n >= 1);

    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    Ok(Walkthrough {
        started_at,
        duration_s,
        sections,
        number,
        title,
    })
}
