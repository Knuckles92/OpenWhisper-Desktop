//! Meeting exporters: Markdown, JSON, plain-text transcript (TXT), and bulk ZIP archive.
//!
//! Mirrors OpenWhisper's `meeting/export.py` and `meeting/time_utils.py`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::error::{MeetingError, MeetingResult};
use crate::state::{MeetingState, ParticipantKind, StoredSegment};

pub mod collection;

/// Placeholder shown when a meeting timestamp cannot be parsed.
pub const UNKNOWN_DATE: &str = "Unknown date";

/// Format elapsed seconds as `MM:SS` (or `H:MM:SS` when >= 1 hour).
#[must_use]
pub fn format_elapsed(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "00:00".to_owned();
    }
    let total = seconds.floor().min(u64::MAX as f64) as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Format elapsed seconds as `MM:SS` (always minutes:seconds, matching `meeting.export.transcript_txt.py`).
#[must_use]
pub fn format_mmss(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "00:00".to_owned();
    }
    let total = seconds.floor().min(u64::MAX as f64) as u64;
    let mins = total / 60;
    let secs = total % 60;
    format!("{mins:02}:{secs:02}")
}

/// Demote Markdown ATX headings (`#`..`######`) by `offset` levels (clamped at 6),
/// leaving fenced code blocks (```` ``` ```` and `~~~`) untouched (`meeting.export.markdown.py`).
#[must_use]
pub fn demote_headings(markdown: &str, offset: usize) -> String {
    if markdown.is_empty() || offset == 0 {
        return markdown.to_owned();
    }
    let mut out = Vec::new();
    let mut fence_char: Option<char> = None;
    let mut fence_len: usize = 0;

    for line in markdown.split('\n') {
        let stripped_cr = line.strip_suffix('\r').unwrap_or(line);
        let has_cr = line.ends_with('\r');
        let trimmed_start = stripped_cr.trim_start_matches(' ');
        let leading_spaces = stripped_cr.len() - trimmed_start.len();

        if let Some(fc) = fence_char {
            let run = trimmed_start.chars().take_while(|&c| c == fc).count();
            if run >= fence_len && trimmed_start[run..].trim().is_empty() {
                fence_char = None;
                fence_len = 0;
            }
            out.push(line.to_owned());
            continue;
        }

        if leading_spaces <= 3
            && (trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~"))
        {
            let fc = trimmed_start.chars().next().unwrap_or('`');
            let run = trimmed_start.chars().take_while(|&c| c == fc).count();
            if run >= 3 {
                fence_char = Some(fc);
                fence_len = run;
                out.push(line.to_owned());
                continue;
            }
        }

        let hashes = stripped_cr.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            let rest = &stripped_cr[hashes..];
            if rest.starts_with([' ', '\t']) {
                let new_level = (hashes + offset).min(6);
                let mut rebuilt = "#".repeat(new_level);
                rebuilt.push_str(rest);
                if has_cr {
                    rebuilt.push('\r');
                }
                out.push(rebuilt);
                continue;
            }
        }
        out.push(line.to_owned());
    }
    out.join("\n")
}

/// Export format selector supported by REST `/api/export/{format}` and desktop export dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Markdown,
    Json,
    Txt,
}

impl ExportFormat {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "md" | "markdown" => Some(Self::Markdown),
            "json" => Some(Self::Json),
            "txt" | "text" => Some(Self::Txt),
            _ => None,
        }
    }

    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Json => "json",
            Self::Txt => "txt",
        }
    }

    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown; charset=utf-8",
            Self::Json => "application/json; charset=utf-8",
            Self::Txt => "text/plain; charset=utf-8",
        }
    }
}

mod sections;

pub const FORMAT_VERSION: u8 = 1;

fn local_time(raw: &str) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::{DateTime, Local, NaiveDateTime};
    if let Ok(time) = DateTime::parse_from_rfc3339(raw.trim()) {
        return Some(time.with_timezone(&Local));
    }
    // Older sessions store local wall time without a timezone.
    raw.trim()
        .parse::<NaiveDateTime>()
        .ok()?
        .and_local_timezone(Local)
        .earliest()
}

fn date_line(state: &MeetingState) -> String {
    local_time(&state.started_at)
        .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| state.started_at.trim().to_owned())
}

#[must_use]
pub fn resolve_title(state: &MeetingState) -> String {
    if !state.title.trim().is_empty() {
        return state.title.trim().to_owned();
    }
    local_time(&state.started_at)
        .map(|time| format!("Meeting {}", time.format("%Y-%m-%d")))
        .unwrap_or_else(|| "Meeting".into())
}

fn participant_names(state: &MeetingState) -> String {
    let mut participants: Vec<_> = state.participants.iter().collect();
    participants.sort_by_key(|p| p.kind != ParticipantKind::Me);
    participants
        .iter()
        .map(|p| p.display_name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn speaker_display<'a>(state: &'a MeetingState, seg: &'a StoredSegment) -> &'a str {
    seg.speaker_participant_id
        .as_deref()
        .and_then(|id| state.participants.iter().find(|p| p.id == id))
        .map(|p| p.display_name.trim())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            seg.speaker_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(if seg.channel == "mic" { "Me" } else { "Others" })
}

/// Export a meeting document and its transcript to Markdown.
#[must_use]
pub fn export_markdown(state: &MeetingState, segments: &[StoredSegment]) -> String {
    export_markdown_with_options(state, segments, true, true)
}

#[must_use]
pub fn export_markdown_with_options(
    state: &MeetingState,
    segments: &[StoredSegment],
    include_transcript: bool,
    include_intelligence: bool,
) -> String {
    let mut out = format!("# {}\n\n", resolve_title(state));
    out.push_str(&format!("- **Meeting ID:** `{}`\n", state.meeting_id));
    let date = date_line(state);
    out.push_str(&format!(
        "- **Started:** {}\n",
        if date.is_empty() { UNKNOWN_DATE } else { &date }
    ));
    if let Some(ended) = &state.ended_at {
        let date = local_time(ended)
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| ended.to_owned());
        out.push_str(&format!("- **Ended:** {date}\n"));
    }
    let duration = segments
        .iter()
        .map(|s| s.end_s)
        .filter(|s| s.is_finite() && *s > 0.0)
        .max_by(f64::total_cmp)
        .map(|s| s as i64)
        .or_else(|| {
            let end = local_time(state.ended_at.as_deref()?)?;
            let start = local_time(&state.started_at)?;
            Some((end - start).num_seconds().max(0))
        });
    if let Some(secs) = duration {
        out.push_str(&format!(
            "- Duration {:02}:{:02}:{:02}\n",
            secs / 3600,
            secs % 3600 / 60,
            secs % 60
        ));
    }
    let names = participant_names(state);
    if !names.is_empty() {
        out.push_str(&format!("- Participants: {names}\n"));
    }
    out.push('\n');
    if !state.meeting_brief.trim().is_empty() {
        out.push_str("## Meeting Brief\n\n");
        for line in state.meeting_brief.trim().lines() {
            out.push_str(&format!("> {line}\n"));
        }
        out.push('\n');
    }
    if include_intelligence {
        sections::append_report(&mut out, state, segments);
    }
    if include_transcript && segments.iter().any(|s| !s.text.trim().is_empty()) {
        out.push_str("## Transcript\n\n");
        for seg in segments.iter().filter(|s| !s.text.trim().is_empty()) {
            out.push_str(&format!(
                "[{}] **{}:** {}  \n",
                format_elapsed(seg.start_s),
                speaker_display(state, seg),
                seg.text.trim()
            ));
        }
    }
    out
}

/// Formats supported by Save in the desktop reader.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ReaderFormat {
    Md,
    Txt,
    Html,
    Pdf,
}

impl ReaderFormat {
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Txt => "txt",
            Self::Html => "html",
            Self::Pdf => "pdf",
        }
    }
}

/// Notes and saved reports for the desktop reader. The transcript already
/// travels in the detail payload and the brief also belongs on its own page.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ReaderReport {
    pub brief: String,
    pub markdown: String,
}

#[must_use]
pub fn reader_report(meeting: &ow_db::Meeting) -> Option<ReaderReport> {
    let mut state = crate::state::parse_saved_state(meeting.state_json.as_deref()?).ok()?;
    state.edited_notes = crate::state::editable_notes(meeting, &state.topic);
    if state.rolling_summary.is_empty() {
        state.rolling_summary.clone_from(&meeting.summary);
    }
    let mut markdown = String::new();
    sections::append_report(&mut markdown, &state, &[]);
    Some(ReaderReport {
        brief: state.meeting_brief,
        markdown,
    })
}

/// Export a meeting document and its transcript to pretty-printed JSON.
pub fn export_json(state: &MeetingState, segments: &[StoredSegment]) -> MeetingResult<String> {
    json_document(state, segments, None, None)
}

/// Preserve raw speech behind reversible corrections, including in the live host dashboard.
pub fn export_json_from_store(
    store: &crate::state::MeetingStateStore,
    state: &MeetingState,
    row: &ow_db::Meeting,
) -> MeetingResult<String> {
    let raw = store.raw_segments();
    export_json_from_raw(state, raw, row)
}

/// Desktop readers can also export a paired meeting already present on this computer.
pub fn export_json_from_raw(
    state: &MeetingState,
    raw: Vec<StoredSegment>,
    row: &ow_db::Meeting,
) -> MeetingResult<String> {
    let segments = state.project(raw.clone());
    json_document(state, &segments, Some(row), Some(&raw))
}

fn json_document(
    state: &MeetingState,
    segments: &[StoredSegment],
    row: Option<&ow_db::Meeting>,
    raw: Option<&[StoredSegment]>,
) -> MeetingResult<String> {
    // Explicit allowlist. Never serialize a DB row wholesale: metadata can
    // include private agent notes, machine paths and pairing information.
    let mut meeting = json!({
        "id": state.meeting_id, "meeting_id": state.meeting_id, "title": state.title,
        "status": state.status, "started_at": state.started_at, "ended_at": state.ended_at,
        "state_seq": state.seq, "summary": state.rolling_summary,
    });
    if let Some(row) = row {
        meeting["paused_total_ms"] = json!(row.paused_total_ms);
        meeting["asr_model"] = json!(row.asr_model);
        meeting["agent_provider"] = json!(row.agent_provider);
        meeting["agent_model"] = json!(row.agent_model);
        meeting["created_at"] = json!(row.created_at);
        meeting["updated_at"] = json!(row.updated_at);
    }
    // Retain the earlier Rust top-level keys for clients reading older exports.
    let mut doc = json!({
        "format_version": FORMAT_VERSION,
        "meeting": meeting,
        "meeting_id": state.meeting_id,
        "title": state.title,
        "status": state.status,
        "started_at": state.started_at,
        "ended_at": state.ended_at,
        "state": state,
        "segments": segments,
    });
    if let Some(raw) = raw {
        for (i, (original, displayed)) in raw.iter().zip(segments).enumerate() {
            if original.text != displayed.text {
                doc["segments"][i]["original_text"] = json!(original.text);
            }
        }
    }
    if !state.edited_notes.is_empty() {
        doc["notes"] = json!(state.edited_notes);
        doc["meeting"]["notes"] = json!(state.edited_notes);
    }
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// The interchange text format always includes the hour, even in short meetings.
fn transcript_clock(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds as u64
    } else {
        0
    };
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        total % 3600 / 60,
        total % 60
    )
}

/// Export a meeting's transcript as clean timestamped plain text.
#[must_use]
pub fn export_txt(state: &MeetingState, segments: &[StoredSegment]) -> String {
    let mut out = format!("{}\n", resolve_title(state));
    let date = date_line(state);
    if !date.is_empty() {
        out.push_str(&format!("{date}\n"));
    }
    let names = participant_names(state);
    if !names.is_empty() {
        out.push_str(&format!("Participants: {names}\n"));
    }
    out.push('\n');
    let start = out.len();
    for seg in segments.iter().filter(|s| !s.text.trim().is_empty()) {
        out.push_str(&format!(
            "[{}] {}: {}\n",
            transcript_clock(seg.start_s),
            speaker_display(state, seg),
            seg.text.trim()
        ));
    }
    if out.len() == start {
        out.push_str("(no transcript)\n");
    }
    out
}

/// Export a single meeting in the requested [`ExportFormat`].
pub fn export_meeting(
    format: ExportFormat,
    state: &MeetingState,
    segments: &[StoredSegment],
) -> MeetingResult<String> {
    match format {
        ExportFormat::Markdown => Ok(export_markdown(state, segments)),
        ExportFormat::Json => export_json(state, segments),
        ExportFormat::Txt => Ok(export_txt(state, segments)),
    }
}

/// Sanitize a meeting title for safe use as a filename component (`meeting.export.bulk.py`).
#[must_use]
pub fn sanitize_filename(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_sep = false;
        } else if matches!(ch, '-' | '_') {
            if !prev_sep {
                out.push(ch);
                prev_sep = true;
            }
        } else if !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches(['_', '-', '.']);
    let capped: String = trimmed
        .chars()
        .take(64)
        .collect::<String>()
        .trim_end_matches(['_', '-', '.'])
        .to_owned();
    if capped.is_empty() {
        "meeting".to_owned()
    } else {
        capped
    }
}

/// Bulk-export multiple meetings into a ZIP archive at `dest_zip` in the chosen format.
pub fn export_bulk_zip(
    meetings: &[(MeetingState, Vec<StoredSegment>)],
    format: ExportFormat,
    dest_zip: &Path,
) -> MeetingResult<usize> {
    if let Some(parent) = dest_zip.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::create(dest_zip)?;
    let mut zip = zip::ZipWriter::new(file);
    for (idx, (state, segments)) in meetings.iter().enumerate() {
        let content = export_meeting(format, state, segments)?;
        write_member(&mut zip, idx, state, &content, format)?;
    }
    zip.finish()
        .map_err(|e| MeetingError::Export(format!("zip finish failed: {e}")))?;
    Ok(meetings.len())
}

fn write_member(
    zip: &mut zip::ZipWriter<std::fs::File>,
    idx: usize,
    state: &MeetingState,
    content: &str,
    format: ExportFormat,
) -> MeetingResult<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let base = sanitize_filename(&state.title);
    let entry_name = format!(
        "{:03}_{}_{}.{}",
        idx + 1,
        base,
        sanitize_filename(&state.meeting_id),
        format.extension()
    );
    zip.start_file(&entry_name, options)
        .map_err(|e| MeetingError::Export(format!("zip start_file failed: {e}")))?;
    zip.write_all(content.as_bytes())?;
    Ok(())
}

/// Export only the selected local sessions. Load and release one transcript at
/// a time. A missing or unfinished meeting must not leave a partial archive.
pub fn export_saved_archive(
    repo: &Arc<ow_db::MeetingsRepository>,
    ids: &[String],
    format: ExportFormat,
    dir: &Path,
) -> MeetingResult<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    if ids.is_empty() || !ids.iter().all(|id| seen.insert(id)) {
        return Err(MeetingError::Validation(
            "Select at least one meeting and avoid duplicate entries.".into(),
        ));
    }
    std::fs::create_dir_all(dir)?;
    let name = format!(
        "Meetings-{}-{}.zip",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let path = dir.join(name);
    let file = std::fs::File::create_new(&path)?;
    let result = (|| -> MeetingResult<()> {
        let mut zip = zip::ZipWriter::new(file);
        for (idx, id) in ids.iter().enumerate() {
            let store = crate::state::MeetingStateStore::open_from_db(Arc::clone(repo), id)?;
            let mut state = store.snapshot();
            let row = repo
                .get(id)?
                .ok_or_else(|| MeetingError::NotFound(id.clone()))?;
            state.edited_notes = crate::state::editable_notes(&row, &state.topic);
            if !matches!(state.status.as_str(), "ended" | "failed" | "completed") {
                return Err(MeetingError::Validation(
                    "Only finished meetings can be exported.".into(),
                ));
            }
            let content = if format == ExportFormat::Json {
                export_json_from_store(&store, &state, &row)?
            } else {
                export_meeting(format, &state, &store.segments())?
            };
            write_member(&mut zip, idx, &state, &content, format)?;
        }
        zip.finish()
            .map_err(|e| MeetingError::Export(e.to_string()))?
            .sync_all()?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}
