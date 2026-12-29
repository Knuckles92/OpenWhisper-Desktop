//! Meeting exporters: Markdown, JSON, plain-text transcript (TXT), and bulk ZIP archive.
//!
//! Mirrors OpenWhisper's `meeting/export.py` and `meeting/time_utils.py`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::error::{MeetingError, MeetingResult};
use crate::state::{ItemStatus, MeetingState, QuestionStatus, ReportStatus, StoredSegment};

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

fn speaker_display(seg: &StoredSegment) -> &str {
    if let Some(label) = seg.speaker_label.as_deref()
        && !label.trim().is_empty()
    {
        return label.trim();
    }
    if seg.channel == "mic" { "Me" } else { "Others" }
}

/// Export a meeting document and its transcript to Markdown.
#[must_use]
pub fn export_markdown(state: &MeetingState, segments: &[StoredSegment]) -> String {
    let mut out = String::new();
    let title = if state.title.trim().is_empty() {
        "Untitled meeting"
    } else {
        state.title.trim()
    };
    out.push_str(&format!("# {title}\n\n"));
    let date_str = if state.started_at.trim().is_empty() {
        UNKNOWN_DATE
    } else {
        state.started_at.as_str()
    };
    out.push_str(&format!("- **Meeting ID:** `{}`\n", state.meeting_id));
    out.push_str(&format!("- **Started:** {date_str}\n"));
    if let Some(ended) = &state.ended_at {
        out.push_str(&format!("- **Ended:** {ended}\n"));
    }
    if !state.topic.trim().is_empty() {
        out.push_str(&format!("- **Topic:** {}\n", state.topic.trim()));
    }
    out.push('\n');

    if !state.meeting_brief.trim().is_empty() {
        out.push_str(&format!(
            "## Meeting Brief\n\n{}\n\n",
            state.meeting_brief.trim()
        ));
    }
    append_report(&mut out, state);

    let non_empty_segs: Vec<_> = segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .collect();
    if !non_empty_segs.is_empty() {
        out.push_str("## Transcript\n\n");
        for seg in non_empty_segs {
            out.push_str(&format!(
                "[{}] **{}:** {}\n",
                format_elapsed(seg.start_s),
                speaker_display(seg),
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
    let mut state = serde_json::from_str::<MeetingState>(meeting.state_json.as_deref()?).ok()?;
    state.edited_notes = crate::state::editable_notes(meeting, &state.topic);
    if state.rolling_summary.is_empty() {
        state.rolling_summary.clone_from(&meeting.summary);
    }
    // Include the metadata stored alongside each card in the reader's snapshot.
    for (key, cards) in &mut state.cards {
        for card in cards {
            let field = |name: &str| {
                card.data[name]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            match key.as_str() {
                "action_items" => {
                    if let Some(due) = field("deadline").or_else(|| field("due_date")) {
                        card.text.push_str(&format!(" — Due {due}"));
                    }
                    if let Some(owner) = field("owner_participant_id")
                        .and_then(|id| state.participants.iter().find(|p| p.id == id))
                    {
                        card.text.push_str(&format!(" — {}", owner.display_name));
                    }
                }
                "risks" => {
                    if let Some(severity) = field("severity") {
                        card.text = format!("**[{severity}]** {}", card.text);
                    }
                }
                "live_notes" => {
                    let time = card.data["start_s"]
                        .as_f64()
                        .filter(|s| *s >= 0.0)
                        .map(format_elapsed);
                    let prefix = [time.as_deref(), field("heading")]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !prefix.is_empty() {
                        card.text = format!("**{prefix}** — {}", card.text);
                    }
                }
                _ => {}
            }
        }
    }
    let mut markdown = String::new();
    if !state.topic.trim().is_empty() {
        markdown.push_str(&format!("## Topic\n\n{}\n\n", state.topic.trim()));
    }
    append_report(&mut markdown, &state);
    if !state.highlights.is_empty() {
        markdown.push_str("## Meeting Pulses\n\n");
        for pulse in &state.highlights {
            markdown.push_str(&format!(
                "- [{}] {}\n",
                format_elapsed(pulse.start_s),
                pulse.text
            ));
        }
    }
    Some(ReaderReport {
        brief: state.meeting_brief,
        markdown,
    })
}

fn append_report(out: &mut String, state: &MeetingState) {
    if !state.edited_notes.trim().is_empty() {
        out.push_str(&format!("## Notes\n\n{}\n\n", state.edited_notes.trim()));
    }
    if !state.rolling_summary.trim().is_empty() {
        out.push_str("## Summary\n\n");
        out.push_str(state.rolling_summary.trim());
        out.push_str("\n\n");
    }

    let sections: &[(&str, &str)] = &[
        ("key_points", "Key Points"),
        ("decisions", "Decisions"),
        ("action_items", "Action Items"),
        ("risks", "Risks"),
        ("live_notes", "Meeting Notes"),
        ("user_notes", "Your Notes"),
        ("timeline", "Timeline"),
    ];
    for (key, heading) in sections {
        if let Some(items) = state.cards.get(*key) {
            let visible: Vec<_> = items
                .iter()
                .filter(|item| item.status != ItemStatus::Removed && !item.text.trim().is_empty())
                .collect();
            if !visible.is_empty() {
                out.push_str(&format!("## {heading}\n\n"));
                for item in visible {
                    let prefix = if matches!(*key, "timeline" | "user_notes") {
                        item.data
                            .get("start_s")
                            .and_then(|v| match v {
                                Value::Number(n) => n.as_f64(),
                                Value::String(s) => s.trim().parse::<f64>().ok(),
                                _ => None,
                            })
                            .filter(|s| s.is_finite() && *s >= 0.0)
                            .map(|s| format!("[{}] ", format_elapsed(s)))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    out.push_str(&format!("- {prefix}{}\n", item.text.trim()));
                }
                out.push('\n');
            }
        }
    }

    let visible_questions: Vec<_> = state
        .questions
        .iter()
        .filter(|q| q.status != QuestionStatus::Dismissed && !q.text.trim().is_empty())
        .collect();
    if !visible_questions.is_empty() {
        out.push_str("## Questions\n\n");
        for q in visible_questions {
            out.push_str(&format!("- **{}** ({})", q.text.trim(), q.status));
            if let Some(ans) = q
                .answer_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push_str(&format!(" — {ans}"));
            }
            out.push('\n');
        }
        out.push('\n');
    }

    let ready_reports: Vec<_> = state
        .custom_reports
        .iter()
        .filter(|r| r.status == ReportStatus::Ready && !r.markdown.trim().is_empty())
        .collect();
    if !ready_reports.is_empty() {
        out.push_str("## Custom Reports\n\n");
        for rep in ready_reports {
            let rep_title = if rep.title.trim().is_empty() {
                "Custom Report"
            } else {
                rep.title.trim()
            };
            out.push_str(&format!("### {rep_title}\n\n"));
            out.push_str(&demote_headings(rep.markdown.trim(), 3));
            out.push_str("\n\n");
        }
    }
}

/// Export a meeting document and its transcript to pretty-printed JSON.
pub fn export_json(state: &MeetingState, segments: &[StoredSegment]) -> MeetingResult<String> {
    let mut doc = json!({
        "meeting_id": state.meeting_id,
        "title": state.title,
        "status": state.status,
        "started_at": state.started_at,
        "ended_at": state.ended_at,
        "state": state,
        "segments": segments,
    });
    if !state.edited_notes.is_empty() {
        doc["notes"] = json!(state.edited_notes);
    }
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// Export a meeting's transcript as clean timestamped plain text.
#[must_use]
pub fn export_txt(state: &MeetingState, segments: &[StoredSegment]) -> String {
    let mut out = String::new();
    let title = if state.title.trim().is_empty() {
        "Untitled meeting"
    } else {
        state.title.trim()
    };
    out.push_str(&format!("{title}\n"));
    out.push_str(&"=".repeat(title.chars().count().clamp(3, 80)));
    out.push_str("\n\n");
    for seg in segments {
        let text = seg.text.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "[{}] {}: {}\n",
            format_elapsed(seg.start_s),
            speaker_display(seg),
            text
        ));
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
        write_member(&mut zip, idx, state, segments, format)?;
    }
    zip.finish()
        .map_err(|e| MeetingError::Export(format!("zip finish failed: {e}")))?;
    Ok(meetings.len())
}

fn write_member(
    zip: &mut zip::ZipWriter<std::fs::File>,
    idx: usize,
    state: &MeetingState,
    segments: &[StoredSegment],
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
    let content = export_meeting(format, state, segments)?;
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
    if ids.is_empty() || ids.len() > 500 || !ids.iter().all(|id| seen.insert(id)) {
        return Err(MeetingError::Validation(
            "Select between 1 and 500 different meetings.".into(),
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
            if let Some(row) = repo.get(id)? {
                state.edited_notes = crate::state::editable_notes(&row, &state.topic);
            }
            if !matches!(state.status.as_str(), "ended" | "failed" | "completed") {
                return Err(MeetingError::Validation(
                    "Only finished meetings can be exported.".into(),
                ));
            }
            write_member(&mut zip, idx, &state, &store.segments(), format)?;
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
