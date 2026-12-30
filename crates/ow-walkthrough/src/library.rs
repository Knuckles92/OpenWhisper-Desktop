//! Walkthrough library management: storyboard review edits, numbering, retention pruning,
//! full-text library search, write-up style presets, and versioned write-ups (`Version N of M`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use ow_core::{WalkthroughPageSize, WalkthroughSettings};
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::document::write_pdf;
use crate::error::{Result, WalkthroughError};
use crate::markdown::{image_regex, image_target, marked_text, render_markdown, write_markdown};
use crate::session::{
    Note, Shot, WalkthroughResult, WalkthroughSession, WalkthroughWriteUpPort,
    consolidate_resumed_audio,
};
use crate::storage::{
    COUNTER_NAME, DOCX_NAME, DRAFT_NAME, DocumentFormat, Look, MANIFEST_NAME, MARKDOWN_NAME,
    ORIGINAL_MANIFEST_NAME, PDF_NAME, PREFERENCES_NAME, Section, TITLE, Walkthrough, atomic_json,
    earlier_write_up_version, is_fixed_walkthrough_file, is_symlink, is_valid_folder_name,
    is_valid_resumed_audio_name, is_valid_shot_name, load_document, local_file, publish_files,
    read_json_value, validate_shot_file, write_manifest,
};
use crate::word::write_docx;
use crate::write_up::{
    DEFAULT_INSTRUCTIONS, WriteUpOptions, earlier_write_ups, publish_write_up, run_write_up,
    write_up_names, written_up,
};

/// Maximum allowed length for a custom write-up style name.
pub const MAX_STYLE_NAME: usize = 60;
/// Maximum number of saved user styles beside the built-in default style.
pub const MAX_STYLES: usize = 30;
/// Maximum retention days (0 means keep forever).
pub const MAX_RETENTION_DAYS: u32 = 3650;

// ---------------------------------------------------------------------------
// Document Building (Finalizing a Session)
// ---------------------------------------------------------------------------

/// Build and persist a finished walkthrough's Markdown, PDF, DOCX, and manifest v1 JSON.
///
/// Also deletes any `pending_removals` images, removes `draft.json`, and consolidates
/// resumed audio files into `audio.wav`.
#[allow(clippy::too_many_arguments)]
pub fn build_documents(
    session: &mut WalkthroughSession,
    shots: &[Shot],
    texts: &[String],
    raw_texts: &[String],
    duration_s: f64,
    notes: &[Note],
    format: &DocumentFormat,
    page_size: WalkthroughPageSize,
) -> Result<WalkthroughResult> {
    if texts.len() < shots.len() + 1 {
        return Err(WalkthroughError::invalid_input(
            "section text count must be at least shots.len() + 1",
        ));
    }

    let held_for = |index: usize| -> Vec<String> {
        notes
            .iter()
            .filter(|n| n.section == index)
            .map(|n| n.text.clone())
            .collect()
    };

    let mut sections = Vec::with_capacity(shots.len() + 1);
    for (index, shot) in shots.iter().enumerate() {
        sections.push(Section {
            text: texts[index].clone(),
            shot: Some(shot.path.clone()),
            kept_at_s: Some(shot.kept_at_s),
            omitted: None,
            notes: held_for(index),
            caption: None,
        });
    }
    sections.push(Section {
        text: texts[shots.len()].clone(),
        shot: None,
        kept_at_s: None,
        omitted: None,
        notes: held_for(shots.len()),
        caption: None,
    });

    let folder = session.ensure_folder()?;
    let number = match read_number(&folder) {
        Some(n) => Some(n),
        None => folder.parent().map(allocate_number),
    };

    let walkthrough = Walkthrough::new(session.started_at, duration_s, sections, number);
    let markdown_path = write_markdown(&walkthrough, &folder, format)?;
    let pdf_path = write_pdf(&walkthrough, &folder, page_size, format)?;
    let _docx_path = write_docx(&walkthrough, &folder, page_size, format)?;
    write_manifest(&walkthrough, &folder)?;

    for removed_name in &session.pending_removals {
        let _ = fs::remove_file(folder.join(removed_name));
    }
    let _ = fs::remove_file(folder.join(DRAFT_NAME));
    let _ = consolidate_resumed_audio(&folder, &session.audio_name);

    let history_text = marked_text(texts, shots.len());
    let history_raw_str = marked_text(raw_texts, shots.len());
    let clipboard_text = render_markdown(&walkthrough, &folder, true, format);

    Ok(WalkthroughResult {
        folder,
        pdf: pdf_path,
        markdown: markdown_path,
        clipboard_text,
        history_text: history_text.clone(),
        history_raw: if history_raw_str != history_text {
            Some(history_raw_str)
        } else {
            None
        },
        shots: shots.len(),
        duration_s,
        first_shot: shots.first().map(|s| s.path.clone()),
        written_up: false,
        write_up_error: String::new(),
        lost_shots: session.lost_shots(),
        number,
    })
}

// ---------------------------------------------------------------------------
// Walkthrough Library Enumeration & Numbering
// ---------------------------------------------------------------------------

fn ref_number_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:#?w(?:alkthrough|t)?[-_\s#]?|#)?0*([1-9]\d{0,8})$")
            .expect("valid ref regex")
    })
}

/// Format a walkthrough number as `W-001`, or empty string for `None`/`0`.
#[must_use]
pub fn format_number(number: Option<u64>) -> String {
    match number {
        Some(n) if n >= 1 => format!("W-{n:03}"),
        _ => String::new(),
    }
}

/// Parse `"W-001"`, `"#001"`, `"001"`, `"1"`, or `"wt-001"` into its positive integer.
#[must_use]
pub fn parse_ref_number(reference: &str) -> Option<u64> {
    let caps = ref_number_regex().captures(reference.trim())?;
    caps.get(1)?.as_str().parse::<u64>().ok()
}

/// List valid walkthrough folders directly under `root`, newest first.
#[must_use]
pub fn entries(root: &Path) -> Vec<PathBuf> {
    if !root.exists() || is_symlink(root) {
        return Vec::new();
    }
    let Ok(read_dir) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = read_dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !is_symlink(p)
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_valid_folder_name)
                && (p.join(MANIFEST_NAME).is_file() || p.join(DRAFT_NAME).is_file())
        })
        .collect();
    folders.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    folders
}

/// Read the persisted `number` from `folder/walkthrough.json`, if present.
#[must_use]
pub fn read_number(folder: &Path) -> Option<u64> {
    let manifest_path = folder.join(MANIFEST_NAME);
    if !manifest_path.is_file() {
        return None;
    }
    let val = read_json_value(&manifest_path).ok()?;
    val.get("number")
        .and_then(serde_json::Value::as_u64)
        .filter(|&n| n >= 1)
}

/// Assign stable reference numbers to every walkthrough folder under `root` without mutating disk.
#[must_use]
pub fn folder_numbers(root: &Path) -> HashMap<PathBuf, u64> {
    let mut folders = entries(root);
    folders.reverse(); // oldest first
    let mut assigned = HashMap::new();
    let mut used = HashSet::new();
    let mut unnumbered = Vec::new();

    for folder in folders {
        if let Some(num) = read_number(&folder)
            && used.insert(num)
        {
            assigned.insert(folder, num);
        } else {
            unnumbered.push(folder);
        }
    }

    let mut candidate = 1u64;
    for folder in unnumbered {
        while used.contains(&candidate) {
            candidate += 1;
        }
        assigned.insert(folder, candidate);
        used.insert(candidate);
        candidate += 1;
    }
    assigned
}

/// Resolve the display number for `folder` (saved number, else chronological fallback).
#[must_use]
pub fn number_for(folder: &Path, root: Option<&Path>) -> Option<u64> {
    if let Some(saved) = read_number(folder) {
        return Some(saved);
    }
    let parent = root.or_else(|| folder.parent())?;
    folder_numbers(parent).get(folder).copied()
}

/// Reserve and persist the next monotonic walkthrough number under `root/counter.json`.
pub fn allocate_number(root: &Path) -> u64 {
    let _ = fs::create_dir_all(root);
    let counter_path = root.join(COUNTER_NAME);
    let mut last = 0u64;
    if counter_path.is_file()
        && let Ok(val) = read_json_value(&counter_path)
        && let Some(saved) = val.get("last").and_then(serde_json::Value::as_u64)
    {
        last = saved;
    }
    let existing = folder_numbers(root);
    for (folder, num) in existing {
        if folder.join(MANIFEST_NAME).is_file() {
            last = last.max(num);
        }
    }
    let number = last + 1;
    let _ = atomic_json(&counter_path, &serde_json::json!({ "last": number }));
    number
}

/// Resolve a walkthrough folder by `"latest"`, exact folder name, or reference (`"W-001"`, `"1"`).
#[must_use]
pub fn resolve_folder(root: &Path, reference: &str) -> Option<PathBuf> {
    let token = reference.trim();
    if token.is_empty() {
        return None;
    }
    let folders = entries(root);
    if folders.is_empty() {
        return None;
    }
    if token.eq_ignore_ascii_case("latest") {
        return folders
            .iter()
            .find(|p| p.join(MANIFEST_NAME).is_file())
            .cloned()
            .or_else(|| folders.first().cloned());
    }
    if is_valid_folder_name(token) {
        let target = root.join(token);
        if folders.contains(&target) {
            return Some(target);
        }
    }
    if let Some(wanted) = parse_ref_number(token) {
        let numbers = folder_numbers(root);
        for (folder, num) in numbers {
            if num == wanted {
                return Some(folder);
            }
        }
    }
    None
}

/// Find the newest completed walkthrough folder under `root` (skipping drafts).
#[must_use]
pub fn latest_completed_folder(root: &Path) -> Option<PathBuf> {
    entries(root)
        .into_iter()
        .find(|p| p.join(MANIFEST_NAME).is_file())
}

/// Ignore in-progress drafts. If the newest completed bundle is damaged, let
/// the user know instead of attaching an older guide to the current chat.
pub fn latest_for_paste(root: &Path) -> Result<Option<WalkthroughResult>> {
    let Some(folder) = latest_completed_folder(root) else {
        return Ok(None);
    };
    local_file(&folder, MANIFEST_NAME)?;
    load_result(&folder, false, None).map(Some)
}

// ---------------------------------------------------------------------------
// Storyboard Loading, Review Saves & Versioned Write-Ups
// ---------------------------------------------------------------------------

/// Extract held notes indexed against the currently included screenshots in `walkthrough`.
#[must_use]
pub fn held_notes(walkthrough: &Walkthrough) -> Vec<Note> {
    let mut notes = Vec::new();
    let mut shown = 0usize;
    for section in &walkthrough.sections {
        for text in &section.notes {
            notes.push(Note {
                text: text.clone(),
                section: shown,
            });
        }
        if section.shot.is_some() {
            shown += 1;
        }
    }
    notes
}

/// Load a walkthrough's [`WalkthroughResult`] (its latest write-up, an earlier `version`, or as spoken).
pub fn load_result(folder: &Path, spoken: bool, version: Option<u32>) -> Result<WalkthroughResult> {
    let walkthrough = load_document(folder)?;
    let shots: Vec<PathBuf> = walkthrough
        .sections
        .iter()
        .filter_map(|s| s.shot.clone())
        .collect();
    let is_written = !spoken && written_up(folder);
    let (md_name, pdf_name, _docx_name) = if is_written {
        write_up_names(version)
    } else {
        (
            MARKDOWN_NAME.to_owned(),
            PDF_NAME.to_owned(),
            DOCX_NAME.to_owned(),
        )
    };
    let pdf = local_file(folder, &pdf_name)?;
    let md = local_file(folder, &md_name)?;

    let valid_shot_names: HashSet<String> = shots
        .iter()
        .filter_map(|s| s.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();

    let raw_md = fs::read_to_string(&md)?;
    let clipboard_text = image_regex()
        .replace_all(&raw_md, |caps: &regex::Captures| {
            let alt = caps.get(1).map_or("", |m| m.as_str());
            let name = caps
                .get(2)
                .map_or("", |m| m.as_str())
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>');
            if !valid_shot_names.contains(name) {
                return String::new();
            }
            format!(
                "![{alt}]({})",
                image_target(&folder.join(name), folder, true)
            )
        })
        .into_owned();

    let mut history_parts = Vec::new();
    let mut shot_idx = 0usize;
    for section in &walkthrough.sections {
        let trimmed = section.text.trim();
        if !trimmed.is_empty() {
            history_parts.push(trimmed.to_owned());
        }
        if section.shot.is_some() {
            shot_idx += 1;
            history_parts.push(format!("[Screenshot {shot_idx}]"));
        }
    }

    let number = walkthrough.number.or_else(|| number_for(folder, None));
    Ok(WalkthroughResult {
        folder: folder.to_path_buf(),
        pdf,
        markdown: md,
        clipboard_text,
        history_text: history_parts.join("\n\n"),
        history_raw: None,
        shots: shots.len(),
        duration_s: walkthrough.duration_s,
        first_shot: shots.first().cloned(),
        written_up: is_written,
        write_up_error: String::new(),
        lost_shots: 0,
        number,
    })
}

/// Metadata describing one write-up version in a walkthrough folder (`Version N of M`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteUpVersionInfo {
    /// Archive version number (`Some(1)` for `write-up-1.*`, `None` for the latest `write-up.*`).
    pub version: Option<u32>,
    /// 1-based ordinal in chronological order (`1..=total_versions`).
    pub display_index: usize,
    /// Total number of write-up versions available.
    pub total_versions: usize,
    /// Display string matching OpenWhisper UI (`"Version N of M"`).
    pub label: String,
    pub markdown_path: PathBuf,
    pub pdf_path: PathBuf,
    pub docx_path: PathBuf,
}

/// Enumerate all write-up versions for `folder` in chronological order (`Version 1 of M` .. `Version M of M`).
#[must_use]
pub fn write_up_versions(folder: &Path) -> Vec<WriteUpVersionInfo> {
    if !written_up(folder) {
        return Vec::new();
    }
    let earlier = earlier_write_ups(folder);
    let total = earlier.len() + 1;
    let mut out = Vec::with_capacity(total);

    for (idx, ver) in earlier.into_iter().enumerate() {
        let (md, pdf, docx) = write_up_names(Some(ver));
        let display_index = idx + 1;
        out.push(WriteUpVersionInfo {
            version: Some(ver),
            display_index,
            total_versions: total,
            label: format!("Version {display_index} of {total}"),
            markdown_path: folder.join(md),
            pdf_path: folder.join(pdf),
            docx_path: folder.join(docx),
        });
    }

    let (md, pdf, docx) = write_up_names(None);
    out.push(WriteUpVersionInfo {
        version: None,
        display_index: total,
        total_versions: total,
        label: format!("Version {total} of {total}"),
        markdown_path: folder.join(md),
        pdf_path: folder.join(pdf),
        docx_path: folder.join(docx),
    });

    out
}

/// Edits submitted from the Storyboard Review UI.
#[derive(Debug, Clone, Default)]
pub struct ReviewEdit {
    /// Updated as-spoken text per section in the new display order.
    pub texts: Vec<String>,
    /// Whether each section's screenshot is included (`true`) or omitted (`false`).
    pub keep: Vec<bool>,
    /// Permutation mapping each new section index to the saved section index (`None` = unchanged order).
    pub order: Option<Vec<usize>>,
    /// Optional per-section caption overrides in the new display order.
    pub captions: Option<Vec<Option<String>>>,
    /// Optional walkthrough title update (`Some(Some("New Title"))` sets, `Some(None)` clears).
    pub title: Option<Option<String>>,
}

/// Save storyboard review edits (reorder, toggle include/omit, text/caption/title edits)
/// and atomically regenerate `walkthrough.{md,pdf,docx,json}`, backing up `walkthrough.original.json`.
pub fn save_review(
    folder: &Path,
    edit: &ReviewEdit,
    format: &DocumentFormat,
    page_size: WalkthroughPageSize,
) -> Result<WalkthroughResult> {
    let original = load_document(folder)?;
    let count = original.sections.len();
    let order: Vec<usize> = match edit.order {
        Some(ref o) => o.clone(),
        None => (0..count).collect(),
    };
    let mut sorted_order = order.clone();
    sorted_order.sort_unstable();
    let expected: Vec<usize> = (0..count).collect();
    if edit.texts.len() != count || edit.keep.len() != count || sorted_order != expected {
        return Err(WalkthroughError::invalid_input(
            "The document changed; reopen Review",
        ));
    }
    if let Some(ref caps) = edit.captions
        && caps.len() != count
    {
        return Err(WalkthroughError::invalid_input(
            "The document changed; reopen Review",
        ));
    }

    let mut updated_sections = Vec::with_capacity(count);
    for (display_idx, (&orig_idx, (text, &included))) in order
        .iter()
        .zip(edit.texts.iter().zip(edit.keep.iter()))
        .enumerate()
    {
        let base = &original.sections[orig_idx];
        let image = base.shot.clone().or_else(|| base.omitted.clone());
        let caption = match edit.captions {
            Some(ref caps) => caps[display_idx].clone(),
            None => base.caption.clone(),
        };
        updated_sections.push(Section {
            text: text.clone(),
            shot: if included { image.clone() } else { None },
            kept_at_s: base.kept_at_s,
            omitted: if included { None } else { image },
            notes: base.notes.clone(),
            caption,
        });
    }

    let mut updated = original.clone();
    updated.sections = updated_sections;
    if let Some(ref title_update) = edit.title {
        updated.title = title_update
            .as_ref()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
    }

    publish_spoken(folder, &updated, format, page_size)
}

/// Publish the same four files on initial finish and on a subsequent review.
/// A failed render leaves the previous document intact.
pub fn publish_spoken(
    folder: &Path,
    updated: &Walkthrough,
    format: &DocumentFormat,
    page_size: WalkthroughPageSize,
) -> Result<WalkthroughResult> {
    publish_review(folder, updated, format, page_size, |_| Ok(None))?;
    load_result(folder, true, None)
}

/// A desktop markup edit also needs the UI cache to refer to the new frame.
/// Stage that sidecar alongside the regenerated documents for one rollback.
pub(crate) fn publish_review(
    folder: &Path,
    updated: &Walkthrough,
    format: &DocumentFormat,
    page_size: WalkthroughPageSize,
    stage_sidecar: impl FnOnce(&Path) -> Result<Option<&'static str>>,
) -> Result<()> {
    if is_symlink(folder) {
        return Err(WalkthroughError::invalid_input("Unsafe walkthrough folder"));
    }
    // Stage all regenerated outputs in isolation before atomic publication.
    let staging = tempfile::Builder::new()
        .prefix(".review-")
        .tempdir_in(folder)?;
    let stage = staging.path();

    let mut staged_sections = Vec::with_capacity(updated.sections.len());
    for section in &updated.sections {
        if let Some(img_path) = section.shot.as_ref().or(section.omitted.as_ref()) {
            let name = img_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !is_valid_shot_name(name) || local_file(folder, name)? != *img_path {
                return Err(WalkthroughError::invalid_input("Invalid screenshot path"));
            }
            let staged = stage.join(name);
            // Staging is on the same volume. Link read-only inputs when possible
            // to avoid copying hundreds of megabytes for a single caption change.
            if !staged.exists() && fs::hard_link(img_path, &staged).is_err() {
                fs::copy(img_path, &staged)?;
            }
        }
        staged_sections.push(Section {
            text: section.text.clone(),
            shot: section
                .shot
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| stage.join(n)),
            kept_at_s: section.kept_at_s,
            omitted: section
                .omitted
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| stage.join(n)),
            notes: section.notes.clone(),
            caption: section.caption.clone(),
        });
    }
    let staged = Walkthrough {
        started_at: updated.started_at,
        duration_s: updated.duration_s,
        sections: staged_sections,
        number: updated.number,
        title: updated.title.clone(),
    };

    write_markdown(&staged, stage, format)?;
    write_pdf(&staged, stage, page_size, format)?;
    write_docx(&staged, stage, page_size, format)?;
    write_manifest(&staged, stage)?;

    let orig_backup = folder.join(ORIGINAL_MANIFEST_NAME);
    if !orig_backup.exists() && folder.join(MANIFEST_NAME).is_file() {
        let orig_val = read_json_value(&folder.join(MANIFEST_NAME))?;
        atomic_json(&orig_backup, &orig_val)?;
    }

    let mut outputs = vec![MARKDOWN_NAME, PDF_NAME, DOCX_NAME, MANIFEST_NAME];
    outputs.extend(stage_sidecar(stage)?);
    publish_files(stage, folder, &outputs, &[])
}

/// Split write-up Markdown into editable `(words, image_line)` parts.
#[must_use]
pub fn write_up_parts(text: &str) -> Vec<(String, String)> {
    let img_re = image_regex();
    let mut parts = Vec::new();
    let mut words: Vec<&str> = Vec::new();

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        let trimmed = line.trim();
        let is_standalone_image = img_re
            .captures(trimmed)
            .and_then(|c| c.get(0))
            .is_some_and(|m| m.as_str() == trimmed && !trimmed.is_empty());
        if is_standalone_image {
            parts.push((
                words.join("\n").trim_matches('\n').to_owned(),
                line.to_owned(),
            ));
            words.clear();
        } else {
            words.push(line);
        }
    }

    let rest = words.join("\n").trim_matches('\n').to_owned();
    if !rest.trim().is_empty() || parts.is_empty() {
        parts.push((rest, String::new()));
    }
    parts
}

/// Re-join edited write-up parts back into Markdown.
#[must_use]
pub fn join_write_up(parts: &[(String, String)]) -> String {
    let mut blocks = Vec::new();
    for (words, line) in parts {
        if !words.trim().is_empty() {
            blocks.push(words.trim_matches('\n').to_owned());
        }
        if !line.is_empty() {
            blocks.push(line.clone());
        }
    }
    blocks.join("\n\n")
}

/// Resolve the screenshot path referenced by a write-up image line inside `folder`, if valid.
#[must_use]
pub fn write_up_shot(folder: &Path, line: &str) -> Option<PathBuf> {
    let trimmed = line.trim();
    let caps = image_regex().captures(trimmed)?;
    if caps.get(0)?.as_str() != trimmed {
        return None;
    }
    let name = caps
        .get(2)?
        .as_str()
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    validate_shot_file(folder, Some(name), false).ok().flatten()
}

/// Save manually edited write-up Markdown in place (latest when `version = None`, or an earlier version).
pub fn save_write_up(
    folder: &Path,
    text: &str,
    version: Option<u32>,
    page_size: WalkthroughPageSize,
) -> Result<WalkthroughResult> {
    if !written_up(folder) || version.is_some_and(|v| !earlier_write_ups(folder).contains(&v)) {
        return Err(WalkthroughError::invalid_input(
            "This walkthrough has no write-up to save",
        ));
    }
    let current = load_result(folder, false, version)?;
    publish_write_up(
        &current,
        text.trim_start_matches('\n').trim_end(),
        &Look::default(),
        page_size,
        version,
        false,
    )
}

/// Re-run AI write-up on an existing walkthrough folder from its as-spoken document and held notes.
pub fn retry_write_up(
    folder: &Path,
    options: &WriteUpOptions,
    port: &mut dyn WalkthroughWriteUpPort,
) -> Result<WalkthroughResult> {
    let spoken = load_result(folder, true, None)?;
    let walkthrough = load_document(folder)?;
    let shots: Vec<PathBuf> = walkthrough
        .sections
        .iter()
        .filter_map(|s| s.shot.clone())
        .collect();
    let mut effective = options.clone();
    if effective.notes.is_empty() {
        effective.notes = held_notes(&walkthrough);
    }
    run_write_up(&spoken, &shots, &effective, port)
}

// ---------------------------------------------------------------------------
// Retention Pruning & Safe Deletion
// ---------------------------------------------------------------------------

/// Read configured retention days from `<root>/retention.json` (`0` means keep forever).
#[must_use]
pub fn retention_days(root: &Path) -> u32 {
    let Ok(val) = read_json_value(&root.join(PREFERENCES_NAME)) else {
        return 0;
    };
    val.get("days")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&d| d <= MAX_RETENTION_DAYS)
        .unwrap_or(0)
}

/// Persist retention days (`0..=3650`, where `0` means forever) in `<root>/retention.json`.
pub fn set_retention(root: &Path, days: u32) -> Result<()> {
    if days > MAX_RETENTION_DAYS {
        return Err(WalkthroughError::invalid_input(
            "Keep captures for 0–3650 days; 0 means forever",
        ));
    }
    fs::create_dir_all(root)?;
    atomic_json(
        &root.join(PREFERENCES_NAME),
        &serde_json::json!({ "days": days }),
    )
}

/// List finished walkthrough folders under `root` older than the configured retention cutoff.
///
/// Interrupted drafts (`draft.json`) are never expired.
#[must_use]
pub fn expired_entries(root: &Path, now_epoch_s: Option<f64>) -> Vec<PathBuf> {
    expired_for_days(root, retention_days(root), now_epoch_s)
}

fn expired_for_days(root: &Path, days: u32, now_epoch_s: Option<f64>) -> Vec<PathBuf> {
    if days == 0 {
        return Vec::new();
    }
    let now = now_epoch_s.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    });
    let cutoff = now - f64::from(days) * 86_400.0;

    entries(root)
        .into_iter()
        .filter(|folder| {
            if !matches!(folder.join(DRAFT_NAME).try_exists(), Ok(false)) {
                return false;
            }
            let Ok(manifest) = local_file(folder, MANIFEST_NAME) else {
                return false;
            };
            let Ok(meta) = fs::metadata(&manifest) else {
                return false;
            };
            let Ok(modified) = meta.modified() else {
                return false;
            };
            let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
                return false;
            };
            since_epoch.as_secs_f64() < cutoff
        })
        .collect()
}

/// Older desktop builds used wt-UUID folders and padded or annotated filenames.
pub fn legacy_id(id: &str) -> bool {
    id.strip_prefix("wt-")
        .is_some_and(|s| s.len() == 36 && uuid::Uuid::parse_str(s).is_ok())
}

pub(crate) fn legacy_shot(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("shot-")
        .and_then(|s| s.strip_suffix(".png"))
    else {
        return false;
    };
    matches!(stem.as_bytes(), [b'0', b'1'..=b'9'])
        || stem
            .strip_suffix("-annotated")
            .is_some_and(|s| s.len() == 36 && uuid::Uuid::parse_str(s).is_ok())
}

/// Resolve only a captured PNG inside this guide. Preserve older originals when
/// creating Python-compatible names, including after a storyboard reorder.
pub fn desktop_shot(folder: &Path, path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let file = local_file(folder, name)?;
    if is_valid_shot_name(name) {
        return Ok(file);
    }
    if !legacy_shot(name)
        || !folder
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(legacy_id)
    {
        return Err(WalkthroughError::invalid_input("Invalid screenshot name"));
    }
    let bytes = fs::read(&file)?;
    for index in 1..=100_000 {
        let target = folder.join(format!("shot-{index}.png"));
        if is_symlink(&target) {
            continue;
        }
        if !target.exists() {
            crate::storage::atomic_write_bytes(&target, &bytes)?;
            return Ok(target);
        }
        if target.is_file() && fs::read(&target)? == bytes {
            return Ok(target);
        }
    }
    Err(WalkthroughError::invalid_input("Too many screenshots"))
}

/// Safely delete a walkthrough folder, refusing symlinks, subdirectories, and unrecognized files.
pub fn delete_entry(folder: &Path) -> Result<()> {
    let name = folder.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let legacy = legacy_id(name) && local_file(folder, "walkthrough_meta.json").is_ok();
    if is_symlink(folder) || !(is_valid_folder_name(name) || legacy) {
        return Err(WalkthroughError::invalid_input("Not a walkthrough folder"));
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        let allowed = !is_symlink(&path)
            && path.is_file()
            && (is_fixed_walkthrough_file(&fname_str)
                || fname_str == "walkthrough_meta.json"
                || (legacy && (fname_str == "narration.wav" || legacy_shot(&fname_str)))
                || is_valid_shot_name(&fname_str)
                || is_valid_resumed_audio_name(&fname_str)
                || earlier_write_up_version(&fname_str).is_some());
        if !allowed {
            return Err(WalkthroughError::invalid_input(
                "Folder contains extra files; remove it in your file manager",
            ));
        }
        files.push(path);
    }
    for path in files {
        fs::remove_file(path)?;
    }
    fs::remove_dir(folder)?;
    Ok(())
}

/// The directory is part of the confirmation. A save-folder change must never
/// apply a pending deletion to the newly selected directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RetentionPolicy {
    pub root: PathBuf,
    pub days: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PruneReport {
    pub removed: Vec<String>,
    pub skipped: usize,
}

impl RetentionPolicy {
    #[must_use]
    pub fn read(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            days: retention_days(root),
        }
    }

    /// Only the active application storage root is used for file operations.
    pub fn change(&self, root: &Path, days: u32) -> Result<PruneReport> {
        if is_symlink(root) || self != &Self::read(root) {
            return Err(WalkthroughError::invalid_input(
                "The walkthrough folder or retention setting changed. Refresh the library and try again.",
            ));
        }
        if days == self.days {
            return Ok(PruneReport::default());
        }
        set_retention(root, days)?;
        Ok(prune_for_days(root, days, None))
    }
}

fn prune_for_days(root: &Path, days: u32, now_epoch_s: Option<f64>) -> PruneReport {
    let mut report = PruneReport::default();
    for folder in expired_for_days(root, days, now_epoch_s) {
        // Recheck immediately before deletion. A new draft always wins.
        if matches!(folder.join(DRAFT_NAME).try_exists(), Ok(false))
            && delete_entry(&folder).is_ok()
        {
            if let Some(id) = folder.file_name().and_then(|n| n.to_str()) {
                report.removed.push(id.to_owned());
            }
        } else {
            report.skipped += 1;
        }
    }
    report
}

/// Startup only applies a policy already persisted by the user.
#[must_use]
pub fn prune_report(root: &Path, now_epoch_s: Option<f64>) -> PruneReport {
    prune_for_days(root, retention_days(root), now_epoch_s)
}

pub fn prune(root: &Path, now_epoch_s: Option<f64>) -> usize {
    prune_report(root, now_epoch_s).removed.len()
}

// ---------------------------------------------------------------------------
// Library Listing & Search
// ---------------------------------------------------------------------------

/// Summary record for a walkthrough entry in the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub folder: PathBuf,
    pub folder_name: String,
    pub number: Option<u64>,
    pub reference: String,
    pub title: String,
    pub started_at: String,
    pub duration_s: f64,
    pub shot_count: usize,
    pub is_draft: bool,
    pub written_up: bool,
    pub write_up_version_count: usize,
}

/// One search match returned by [`search_library`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibrarySearchHit {
    pub entry: LibraryEntry,
    /// Relevance score (higher is better: title/ref matches outrank body matches).
    pub score: u32,
    /// Excerpt showing where the query matched.
    pub snippet: String,
}

/// List walkthrough summaries under `root` in reverse chronological order.
#[must_use]
pub fn list_library(root: &Path) -> Vec<LibraryEntry> {
    let numbers = folder_numbers(root);
    let mut out = Vec::new();
    for folder in entries(root) {
        let folder_name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let num = numbers.get(&folder).copied();
        let reference = format_number(num);
        if folder.join(MANIFEST_NAME).is_file() {
            if let Ok(doc) = load_document(&folder) {
                let is_written = written_up(&folder);
                let title = doc
                    .title
                    .clone()
                    .or_else(|| first_write_up_heading(&folder))
                    .unwrap_or_else(|| TITLE.to_owned());
                let version_count = if is_written {
                    earlier_write_ups(&folder).len() + 1
                } else {
                    0
                };
                out.push(LibraryEntry {
                    folder,
                    folder_name,
                    number: num,
                    reference,
                    title,
                    started_at: doc.started_at.to_rfc3339(),
                    duration_s: doc.duration_s,
                    shot_count: doc.included_shot_count(),
                    is_draft: false,
                    written_up: is_written,
                    write_up_version_count: version_count,
                });
            }
        } else if let Ok(draft) = crate::session::read_draft(&folder) {
            out.push(LibraryEntry {
                folder,
                folder_name,
                number: num,
                reference,
                title: format!("{TITLE} (Draft)"),
                started_at: draft.started_at,
                duration_s: 0.0,
                shot_count: draft.shots.len(),
                is_draft: true,
                written_up: false,
                write_up_version_count: 0,
            });
        }
    }
    out
}

fn first_write_up_heading(folder: &Path) -> Option<String> {
    let md = folder.join("write-up.md");
    let raw = fs::read_to_string(md).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let clean = rest.trim().trim_end_matches('#').trim();
            if !clean.is_empty() {
                return Some(clean.to_owned());
            }
        }
    }
    None
}

/// Search walkthroughs under `root` across titles, references (`W-001`), captions,
/// spoken words, and write-up text (case-insensitive multi-term AND matching).
#[must_use]
pub fn search_library(root: &Path, query: &str) -> Vec<LibrarySearchHit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let library = list_library(root);
    if terms.is_empty() {
        return library
            .into_iter()
            .map(|entry| LibrarySearchHit {
                snippet: entry.title.clone(),
                entry,
                score: 1,
            })
            .collect();
    }

    let mut hits = Vec::new();
    for entry in library {
        let mut spoken_parts = Vec::new();
        let mut caption_parts = Vec::new();
        if !entry.is_draft
            && let Ok(doc) = load_document(&entry.folder)
        {
            for section in &doc.sections {
                if !section.text.trim().is_empty() {
                    spoken_parts.push(section.text.trim().to_owned());
                }
                if let Some(ref cap) = section.caption
                    && !cap.trim().is_empty()
                {
                    caption_parts.push(cap.trim().to_owned());
                }
            }
        }
        let write_up_text = if entry.written_up {
            fs::read_to_string(entry.folder.join("write-up.md")).unwrap_or_default()
        } else {
            String::new()
        };

        let title_lower = entry.title.to_lowercase();
        let ref_lower = entry.reference.to_lowercase();
        let folder_lower = entry.folder_name.to_lowercase();
        let captions_joined = caption_parts.join(" ");
        let captions_lower = captions_joined.to_lowercase();
        let spoken_joined = spoken_parts.join(" ");
        let spoken_lower = spoken_joined.to_lowercase();
        let write_up_lower = write_up_text.to_lowercase();

        let mut score = 0u32;
        let mut all_matched = true;
        let mut snippet = String::new();

        for term in &terms {
            let mut term_score = 0u32;
            if ref_lower == *term || title_lower.contains(term) {
                term_score += 10;
                if snippet.is_empty() {
                    snippet = entry.title.clone();
                }
            }
            if captions_lower.contains(term) {
                term_score += 6;
                if snippet.is_empty() {
                    snippet = extract_snippet(&captions_joined, term);
                }
            }
            if spoken_lower.contains(term) {
                term_score += 4;
                if snippet.is_empty() {
                    snippet = extract_snippet(&spoken_joined, term);
                }
            }
            if write_up_lower.contains(term) {
                term_score += 3;
                if snippet.is_empty() {
                    snippet = extract_snippet(&write_up_text, term);
                }
            }
            if folder_lower.contains(term) {
                term_score += 2;
                if snippet.is_empty() {
                    snippet = entry.folder_name.clone();
                }
            }
            if term_score == 0 {
                all_matched = false;
                break;
            }
            score += term_score;
        }

        if all_matched {
            hits.push(LibrarySearchHit {
                entry,
                score,
                snippet,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.entry.folder_name.cmp(&a.entry.folder_name))
    });
    hits
}

fn extract_snippet(haystack: &str, needle_lower: &str) -> String {
    let lower = haystack.to_lowercase();
    let Some(byte_pos) = lower.find(needle_lower) else {
        return haystack.chars().take(120).collect();
    };
    let char_pos = lower[..byte_pos].chars().count();
    let chars: Vec<char> = haystack.chars().collect();
    let start = char_pos.saturating_sub(35);
    let end = (char_pos + needle_lower.chars().count() + 65).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out = format!("…{out}");
    }
    if end < chars.len() {
        out.push('…');
    }
    out.replace('\n', " ")
}

// ---------------------------------------------------------------------------
// Write-Up Style Presets
// ---------------------------------------------------------------------------

/// Named AI write-up prompt preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WriteUpStyle {
    pub id: String,
    pub name: String,
    pub instructions: String,
}

/// Built-in default write-up style (always shown first).
#[must_use]
pub fn default_style() -> WriteUpStyle {
    WriteUpStyle {
        id: "walkthrough".to_owned(),
        name: "Walkthrough".to_owned(),
        instructions: DEFAULT_INSTRUCTIONS.to_owned(),
    }
}

/// Four starter styles shown until the user saves their own list.
#[must_use]
pub fn starter_styles() -> Vec<WriteUpStyle> {
    vec![
        WriteUpStyle {
            id: "step-by-step".to_owned(),
            name: "Step-by-step guide".to_owned(),
            instructions: "Turn this into a how-to guide someone could follow on their own. Give \
it a short title, then numbered steps in the order I did them, each \
saying what to do and what you should see, with the screenshot for \
that step right under it. Tidy my wording and drop filler, but keep \
every detail someone would need to repeat it."
                .to_owned(),
        },
        WriteUpStyle {
            id: "bug-report".to_owned(),
            name: "Bug report".to_owned(),
            instructions: "Write this up as a bug report. Start with a short title and a \
one-sentence summary of the problem, then the steps to reproduce it, \
what happened, and what I expected instead. Put each screenshot where \
it shows the problem best. Keep exact names, numbers and error \
messages as I said or showed them, and don't guess at causes I didn't \
mention."
                .to_owned(),
        },
        WriteUpStyle {
            id: "design-feedback".to_owned(),
            name: "Design feedback".to_owned(),
            instructions: "Write this up as design feedback on the screens I'm showing. Give it a \
short title, then one section per change I'm suggesting: what's there \
now, what I'd change and why, with the screenshot that shows it. End \
with a short list of the proposed changes. Tidy my wording and keep my \
reasoning, but don't add ideas I didn't have."
                .to_owned(),
        },
        WriteUpStyle {
            id: "agent-task".to_owned(),
            name: "Task for an agent".to_owned(),
            instructions: "Write this up as a brief for a coding agent to act on. Give it a short \
title, then the goal in a sentence or two, what to change and where, \
as I described it, and how to tell it's done. Put each screenshot \
beside the part it explains. Keep the exact names of screens, buttons \
and files, and don't add requirements I didn't state."
                .to_owned(),
        },
    ]
}

/// Return the user's saved styles (without the built-in default), or [`starter_styles`] when unset.
#[must_use]
pub fn saved_styles(settings: &WalkthroughSettings) -> Vec<WriteUpStyle> {
    let Some(ref raw) = settings.walkthrough_write_up_styles else {
        return starter_styles();
    };
    let default_id = default_style().id;
    let mut styles = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let (Some(id), Some(name), Some(instructions)) = (
            obj.get("id").and_then(serde_json::Value::as_str),
            obj.get("name").and_then(serde_json::Value::as_str),
            obj.get("instructions").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        let id = id.trim();
        let name = name.trim();
        let instructions = instructions.trim();
        if id.is_empty() || name.is_empty() || instructions.is_empty() {
            continue;
        }
        if id == default_id || !seen.insert(id.to_owned()) {
            continue;
        }
        styles.push(WriteUpStyle {
            id: id.to_owned(),
            name: name.to_owned(),
            instructions: instructions.to_owned(),
        });
        if styles.len() >= MAX_STYLES {
            break;
        }
    }
    styles
}

/// Return every selectable style: the built-in default first, followed by saved/starter styles.
#[must_use]
pub fn load_styles(settings: &WalkthroughSettings) -> Vec<WriteUpStyle> {
    let mut all = vec![default_style()];
    all.extend(saved_styles(settings));
    all
}

fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            other => {
                for lower in other.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

/// Find a style by name (case-insensitive, Unicode casefold).
#[must_use]
pub fn style_named<'a>(name: &str, styles: &'a [WriteUpStyle]) -> Option<&'a WriteUpStyle> {
    let folded = casefold(name.trim());
    styles.iter().find(|s| casefold(&s.name) == folded)
}

/// Find the style matching `instructions` verbatim (blank instructions match the default style).
#[must_use]
pub fn style_for<'a>(instructions: &str, styles: &'a [WriteUpStyle]) -> Option<&'a WriteUpStyle> {
    let trimmed = instructions.trim();
    let target = if trimmed.is_empty() {
        DEFAULT_INSTRUCTIONS
    } else {
        trimmed
    };
    styles.iter().find(|s| s.instructions == target)
}

/// Save or replace a named write-up style inside `settings`.
pub fn save_style(
    settings: &mut WalkthroughSettings,
    name: &str,
    instructions: &str,
) -> Result<WriteUpStyle> {
    let name = name.trim();
    let instructions = instructions.trim();
    if name.is_empty() {
        return Err(WalkthroughError::invalid_input("Give the style a name."));
    }
    if name.chars().count() > MAX_STYLE_NAME {
        return Err(WalkthroughError::invalid_input(format!(
            "Use a name with {MAX_STYLE_NAME} characters or fewer."
        )));
    }
    if instructions.is_empty() {
        return Err(WalkthroughError::invalid_input(
            "Add the instructions for the write-up you want.",
        ));
    }
    let default = default_style();
    let folded_name = casefold(name);
    if folded_name == casefold(&default.name) {
        return Err(WalkthroughError::invalid_input(format!(
            "\"{}\" is the built-in style. Choose another name.",
            default.name
        )));
    }

    let mut styles = saved_styles(settings);
    let existing_pos = styles.iter().position(|s| casefold(&s.name) == folded_name);
    if existing_pos.is_none() && styles.len() >= MAX_STYLES {
        return Err(WalkthroughError::invalid_input(format!(
            "You can keep up to {MAX_STYLES} styles. Delete one first."
        )));
    }

    let id = match existing_pos {
        Some(pos) => styles[pos].id.clone(),
        None => Uuid::new_v4().simple().to_string()[..12].to_owned(),
    };
    let style = WriteUpStyle {
        id,
        name: name.to_owned(),
        instructions: instructions.to_owned(),
    };

    match existing_pos {
        Some(pos) => styles[pos] = style.clone(),
        None => styles.push(style.clone()),
    }

    let serialized: Vec<serde_json::Value> = styles
        .iter()
        .map(|s| serde_json::to_value(s).expect("WriteUpStyle serializes"))
        .collect();
    settings.walkthrough_write_up_styles = Some(serialized);
    Ok(style)
}

/// Apply a prompt choice and any accompanying library edit to the same
/// settings snapshot. The user's words survive deletion of their preset.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum PromptEdit {
    Use {
        instructions: String,
    },
    Save {
        name: String,
        instructions: String,
        #[serde(default)]
        preserve_prompt: bool,
    },
    Delete {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PromptState {
    pub styles: Vec<WriteUpStyle>,
    pub instructions: String,
}

impl PromptState {
    #[must_use]
    pub fn read(settings: &WalkthroughSettings) -> Self {
        Self {
            styles: load_styles(settings),
            instructions: settings.walkthrough_write_up_instructions.clone(),
        }
    }

    pub fn apply(settings: &mut WalkthroughSettings, edit: PromptEdit) -> Result<()> {
        let instructions = match edit {
            PromptEdit::Use { instructions } => instructions,
            PromptEdit::Save {
                name,
                instructions,
                preserve_prompt,
            } => {
                let saved = save_style(settings, &name, &instructions)?;
                if preserve_prompt {
                    return Ok(());
                }
                saved.instructions
            }
            PromptEdit::Delete { id } => {
                if !saved_styles(settings).iter().any(|s| s.id == id) {
                    return Err(WalkthroughError::invalid_input(
                        "Select a saved style to delete.",
                    ));
                }
                delete_style(settings, &id);
                return Ok(());
            }
        };
        settings.walkthrough_write_up_instructions =
            if instructions.trim() == DEFAULT_INSTRUCTIONS.trim() {
                String::new()
            } else {
                instructions.trim().to_owned()
            };
        Ok(())
    }
}

/// Delete a user style by `style_id` (the built-in default style can never be deleted).
pub fn delete_style(settings: &mut WalkthroughSettings, style_id: &str) {
    let remaining: Vec<serde_json::Value> = saved_styles(settings)
        .into_iter()
        .filter(|s| s.id != style_id)
        .map(|s| serde_json::to_value(s).expect("WriteUpStyle serializes"))
        .collect();
    settings.walkthrough_write_up_styles = Some(remaining);
}
