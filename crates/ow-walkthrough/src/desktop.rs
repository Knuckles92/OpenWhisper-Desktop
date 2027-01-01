//! Desktop storyboard adapter for Python-compatible walkthrough folders.
use std::fs;
use std::path::{Path, PathBuf};

use ow_core::WalkthroughSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::{self, desktop_shot, load_result, publish_spoken};
use crate::session::{self, DraftMetadata, DraftShot, WalkthroughSession};
use crate::storage::{self, local_file};
use crate::write_up::{parse_document_text, publish_write_up};
use crate::{DocumentFormat, Result, Section, Walkthrough, WalkthroughError, WalkthroughResult};

const META: &str = "walkthrough_meta.json";
const fn default_true() -> bool {
    true
}

/// Reveal selects the version's PDF or an interrupted capture's draft file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum WalkthroughDocumentAction {
    OpenPdf,
    OpenWord,
    OpenMarkdown,
    Reveal,
}

/// Live UI actions target stable shot IDs. Undo always targets the last
/// capture still on the board, wherever it was moved.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum LiveBoardEdit {
    Undo,
    Remove { shot_id: String },
    Up { shot_id: String },
    Down { shot_id: String },
}

/// Mirrors `WalkthroughShot` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiWalkthroughShot {
    pub id: String,
    pub step_number: u32,
    pub timestamp_sec: f64,
    pub title: String,
    pub narration: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_notes: Vec<String>,
    pub window_title: String,
    pub annotation_summary: String,
    pub aspect_color: String,
    #[serde(default = "default_true")]
    pub included: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub image_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub image_path: Option<String>,
}

/// Mirrors `WalkthroughSummary` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiWalkthroughSummary {
    pub id: String,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub created_at: String,
    pub shot_count: usize,
    pub duration_sec: u64,
    pub status: String,
    pub export_format: String,
    #[serde(default)]
    pub written_up: bool,
}

/// Mirrors `WalkthroughDetail` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiWalkthroughDetail {
    pub id: String,
    /// `R-001`, `M-001` or `W-001`.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    pub created_at: String,
    pub shot_count: usize,
    pub duration_sec: u64,
    pub status: String,
    pub export_format: String,
    pub writeup_markdown: String,
    #[serde(default)]
    pub writeup_versions: Vec<UiWalkthroughWriteupVersion>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub active_writeup_version: Option<u32>,
    pub shots: Vec<UiWalkthroughShot>,
    #[serde(default)]
    pub trailing_narration: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trailing_agent_notes: Vec<String>,
    #[serde(skip_deserializing)]
    pub notes_enabled: bool,
    /// Current session's active click observer, independent of the saved preference.
    #[serde(skip_deserializing)]
    pub auto_mode: bool,
    /// Computed from the current draft and WAV, never trusted from a sidecar.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub draft_audio_ready: Option<bool>,
    /// Only returned by the finish command. Never replay a clipboard confirmation on reopen.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub copied: Option<bool>,
}

/// The sidebar and library search the spoken sections, including narration
/// after the final capture. Only matching summaries need to cross the IPC.
#[derive(Default)]
pub struct LibraryQuery {
    reference: Option<String>,
    terms: Vec<String>,
}

impl LibraryQuery {
    #[must_use]
    pub fn new(query: &str) -> Self {
        Self {
            reference: library::parse_ref_number(query).map(|n| library::format_number(Some(n))),
            terms: query.split_whitespace().map(str::to_lowercase).collect(),
        }
    }

    #[must_use]
    pub fn matches(&self, detail: &UiWalkthroughDetail) -> bool {
        self.matches_with_metadata(detail, None, &[])
    }

    #[must_use]
    pub fn matches_with_metadata(
        &self,
        detail: &UiWalkthroughDetail,
        summary: Option<&str>,
        tags: &[String],
    ) -> bool {
        if self.terms.is_empty() || self.reference.is_some() && self.reference == detail.reference {
            return true;
        }
        let words = [
            detail.reference.as_deref().unwrap_or_default(),
            &detail.title,
            &detail.created_at,
            &detail.status,
            &detail.trailing_narration,
        ]
        .into_iter()
        .chain(summary)
        .chain(tags.iter().map(String::as_str))
        .chain(detail.shots.iter().map(|s| s.narration.as_str()))
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
        self.terms
            .iter()
            .all(|term| words.iter().any(|s| s.contains(term)))
    }
}

/// Result of exporting a walkthrough to PDF, DOCX, or Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WalkthroughExportOutcome {
    pub walkthrough_id: String,
    pub format: String,
    pub output_path: String,
    pub file_name: String,
    pub bytes_written: u64,
    pub content: Option<String>,
}

/// Mirrors `WalkthroughWriteupVersion` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct UiWalkthroughWriteupVersion {
    pub version: u32,
    pub style: String,
    pub created_at: String,
    pub markdown: String,
}

/// Write-ups normally reuse a storyboard preview. Older markup revisions
/// may need their own thumbnail after the original frame was replaced.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WriteupScreenshot {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
}

pub fn read_screenshot_png(file: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    const MAX: u64 = 256 * 1024 * 1024;
    let invalid = || WalkthroughError::invalid_input("Couldn't read the screenshot.");
    let input = fs::File::open(file)?;
    if input.metadata()?.len() > MAX {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    input.take(MAX + 1).read_to_end(&mut bytes)?;
    let pixels = {
        let reader = png::Decoder::new(std::io::Cursor::new(bytes.as_slice()))
            .read_info()
            .map_err(|_| invalid())?;
        let info = reader.info();
        u64::from(info.width) * u64::from(info.height)
    };
    if bytes.len() as u64 > MAX || pixels > MAX / 4 {
        return Err(invalid());
    }
    Ok(bytes)
}

impl UiWalkthroughDetail {
    pub fn save_metadata(&self, folder: &Path) -> Result<()> {
        let mut disk = self.clone();
        disk.copied = None;
        disk.auto_mode = false;
        for shot in &mut disk.shots {
            if shot.image_path.is_some() {
                shot.image_data_url = None;
            }
        }
        storage::atomic_json(&folder.join(META), &disk)
    }

    pub fn load(folder: &Path) -> Result<Self> {
        let id = folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if storage::is_symlink(folder)
            || !(storage::is_valid_folder_name(id) || library::legacy_id(id))
        {
            return Err(WalkthroughError::invalid_input(
                "Invalid walkthrough folder",
            ));
        }
        if folder.join(storage::DRAFT_NAME).exists() {
            let draft = session::read_draft(folder)?;
            let audio = session::draft_audio_name(&draft)?;
            let mut detail = local_file(folder, META)
                .and_then(|meta| storage::read_json_value(&meta))
                .ok()
                .and_then(|v| serde_json::from_value::<Self>(v).ok())
                .unwrap_or_default();
            detail.id = id.to_owned();
            detail.status = "interrupted".into();
            detail.created_at = storage::parse_timestamp(&draft.started_at)?.to_rfc3339();
            if detail.title.trim().is_empty() {
                detail.title = storage::TITLE.into();
            }
            if detail.export_format.is_empty() {
                detail.export_format = "pdf".into();
            }
            let duration = local_file(folder, &audio)
                .ok()
                .and_then(|p| crate::sections::check_wav_complete(&p).ok())
                .map(|(rate, _, frames)| frames as f64 / f64::from(rate));
            detail.draft_audio_ready = Some(duration.is_some());
            detail.duration_sec = duration.unwrap_or_default().ceil() as u64;
            detail.restore_frames(folder, draft.shots);
            return Ok(detail);
        }
        // A review or regeneration in the Python app supersedes our UI cache.
        if let Ok(meta) = local_file(folder, META)
            && let Ok(saved) = meta.metadata().and_then(|m| m.modified())
            && ![storage::MANIFEST_NAME, storage::WRITE_UP_MARKDOWN_NAME]
                .iter()
                .any(|name| {
                    folder
                        .join(name)
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|ts| ts > saved)
                })
            && let Ok(mut detail) = storage::read_json_value(&meta)
                .and_then(|v| serde_json::from_value::<Self>(v).map_err(Into::into))
        {
            detail.id = id.to_owned();
            for shot in &mut detail.shots {
                if let Some(path) = &shot.image_path {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default();
                    if let Ok(file) = local_file(folder, name) {
                        shot.image_path = Some(file.display().to_string());
                    }
                }
            }
            if detail.status == "capturing" || detail.status == "paused" {
                detail.status = "interrupted".into();
            }
            if detail.status == "interrupted" {
                detail.draft_audio_ready = Some(
                    local_file(folder, storage::AUDIO_NAME)
                        .is_ok_and(|audio| crate::sections::check_wav_complete(&audio).is_ok()),
                );
            }
            return Ok(detail);
        }
        // Completed Python guides have a public manifest and no desktop sidecar.
        local_file(folder, storage::MANIFEST_NAME)?;
        let doc = storage::load_document(folder)?;
        let created_at = doc.started_at.to_rfc3339();
        let mut shots = Vec::new();
        let mut trailing = String::new();
        let mut trailing_agent_notes = Vec::new();
        for part in doc.sections {
            trailing_agent_notes.extend(part.notes);
            if !part.text.is_empty() {
                if !trailing.is_empty() {
                    trailing.push_str("\n\n");
                }
                trailing.push_str(&part.text);
            }
            let included = part.shot.is_some();
            if let Some(image) = part.shot.or(part.omitted) {
                let step_number = shots.len() as u32 + 1;
                shots.push(UiWalkthroughShot {
                    id: image
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    step_number,
                    included,
                    title: part
                        .caption
                        .filter(|c| !c.trim().is_empty())
                        .unwrap_or_else(|| format!("Step {step_number}")),
                    timestamp_sec: part.kept_at_s.unwrap_or_default(),
                    narration: std::mem::take(&mut trailing),
                    agent_notes: std::mem::take(&mut trailing_agent_notes),
                    image_path: Some(image.display().to_string()),
                    image_data_url: None,
                    window_title: String::new(),
                    annotation_summary: String::new(),
                    aspect_color: String::new(),
                });
            }
        }
        let mut versions = vec![UiWalkthroughWriteupVersion {
            version: 1,
            style: "As-spoken".into(),
            created_at: created_at.clone(),
            markdown: fs::read_to_string(local_file(folder, storage::MARKDOWN_NAME)?)?,
        }];
        for version in library::write_up_versions(folder) {
            let name = crate::write_up::write_up_names(version.version).0;
            versions.push(UiWalkthroughWriteupVersion {
                version: versions.len() as u32 + 1,
                style: "Walkthrough".into(),
                created_at: created_at.clone(),
                markdown: fs::read_to_string(local_file(folder, &name)?)?,
            });
        }
        Ok(Self {
            id: id.to_owned(),
            reference: doc.number.map(|n| library::format_number(Some(n))),
            title: doc
                .title
                .or_else(|| {
                    versions
                        .first()?
                        .markdown
                        .lines()
                        .next()?
                        .strip_prefix("# ")
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| storage::TITLE.into()),
            created_at,
            duration_sec: doc.duration_s.ceil() as u64,
            status: "ready".into(),
            export_format: "pdf".into(),
            active_writeup_version: Some(versions.len() as u32),
            writeup_markdown: versions.last().unwrap().markdown.clone(),
            writeup_versions: versions,
            shot_count: shots.iter().filter(|s| s.included).count(),
            shots,
            trailing_narration: trailing,
            trailing_agent_notes,
            notes_enabled: false,
            auto_mode: false,
            draft_audio_ready: None,
            copied: None,
        })
    }

    /// An interrupted sidecar can lag the atomic checkpoint. Keep its captions
    /// and IDs only for images still on the board, in checkpoint order.
    fn restore_frames(&mut self, folder: &Path, frames: Vec<DraftShot>) {
        let mut old: std::collections::HashMap<_, _> = std::mem::take(&mut self.shots)
            .into_iter()
            .filter_map(|shot| {
                let name = Path::new(shot.image_path.as_ref()?)
                    .file_name()?
                    .to_str()?
                    .to_owned();
                Some((name, shot))
            })
            .collect();
        for item in frames {
            if !storage::is_valid_shot_name(&item.shot) {
                continue;
            }
            let Ok(path) = local_file(folder, &item.shot) else {
                continue;
            };
            let step_number = self.shots.len() as u32 + 1;
            let mut shot = old.remove(&item.shot).unwrap_or_else(|| UiWalkthroughShot {
                id: item.shot.clone(),
                title: format!("Step {step_number}"),
                window_title: String::new(),
                narration: String::new(),
                agent_notes: Vec::new(),
                annotation_summary: String::new(),
                aspect_color: String::new(),
                included: true,
                image_data_url: None,
                image_path: None,
                timestamp_sec: item.kept_at_s,
                step_number,
            });
            shot.step_number = step_number;
            shot.timestamp_sec = item.kept_at_s;
            shot.image_path = Some(path.display().to_string());
            shot.image_data_url = None;
            self.shots.push(shot);
        }
        self.shot_count = self.shots.iter().filter(|s| s.included).count();
    }

    /// Older Rust builds only wrote a sidecar. Upgrade on explicit recovery.
    pub fn ensure_draft(&self, folder: &Path) -> Result<()> {
        if self.status != "interrupted" || storage::is_symlink(folder) {
            return Err(WalkthroughError::invalid_input(
                "This is not an interrupted walkthrough",
            ));
        }
        if folder.join(storage::DRAFT_NAME).exists() {
            return Ok(());
        }
        if folder.join(storage::MANIFEST_NAME).exists() {
            return Err(WalkthroughError::invalid_input(
                "The walkthrough is already published",
            ));
        }
        let mut shots = Vec::new();
        for shot in &self.shots {
            if let Some(path) = shot.image_path.as_deref() {
                let file = desktop_shot(folder, Path::new(path))?;
                shots.push(DraftShot {
                    shot: file
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    kept_at_s: shot.timestamp_sec,
                });
            }
        }
        shots.sort_by(|a, b| a.kept_at_s.total_cmp(&b.kept_at_s));
        storage::atomic_json(
            &folder.join(storage::DRAFT_NAME),
            &DraftMetadata {
                started_at: self.created_at.clone(),
                version: 1,
                journal_id: String::new(),
                shots,
                notes_s: Vec::new(),
                pending_removals: Vec::new(),
            },
        )
    }

    /// Recheck image readability at recovery time, keeping the library scan cheap.
    pub fn restore_session(&mut self, folder: &Path, session: &WalkthroughSession) {
        self.restore_frames(
            folder,
            session
                .saved_shots()
                .into_iter()
                .map(|s| DraftShot {
                    shot: s
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    kept_at_s: s.kept_at_s,
                })
                .collect(),
        );
        if self.writeup_versions.is_empty() {
            self.writeup_versions.push(UiWalkthroughWriteupVersion {
                version: 1,
                style: "As-spoken".into(),
                created_at: self.created_at.clone(),
                markdown: String::new(),
            });
            self.active_writeup_version = Some(1);
        }
    }

    /// Keep shot metadata and the recording cut plan together under the same
    /// session lock. Never take a path or a capture number from the webview.
    pub fn edit_live_board(
        &mut self,
        session: &mut WalkthroughSession,
        edit: LiveBoardEdit,
    ) -> Result<()> {
        let numbers = session.capture_numbers();
        let stale = || WalkthroughError::invalid_input("The capture board has changed. Try again.");
        if !session.is_open() || numbers.len() != self.shots.len() {
            return Err(stale());
        }
        let place = match &edit {
            LiveBoardEdit::Undo => numbers
                .iter()
                .enumerate()
                .max_by_key(|(_, n)| *n)
                .map(|(i, _)| i),
            LiveBoardEdit::Remove { shot_id }
            | LiveBoardEdit::Up { shot_id }
            | LiveBoardEdit::Down { shot_id } => self.shots.iter().position(|s| &s.id == shot_id),
        }
        .ok_or_else(stale)?;
        let number = numbers[place];
        match edit {
            LiveBoardEdit::Undo | LiveBoardEdit::Remove { .. } => {
                if !session.remove_shot(number) {
                    return Err(stale());
                }
                self.shots.remove(place);
            }
            LiveBoardEdit::Up { .. } | LiveBoardEdit::Down { .. } => {
                let step = if matches!(edit, LiveBoardEdit::Up { .. }) {
                    -1
                } else {
                    1
                };
                if !session.move_shot(number, step) {
                    return Err(stale());
                }
                self.shots
                    .swap(place, place.saturating_add_signed(step as isize));
            }
        }
        for (i, shot) in self.shots.iter_mut().enumerate() {
            let default_title = shot.title.trim().is_empty()
                || crate::markdown::is_default_step_caption(&shot.title, shot.step_number as usize);
            shot.step_number = i as u32 + 1;
            if default_title {
                shot.title = format!("Step {}", shot.step_number);
            }
        }
        self.shot_count = self.shots.iter().filter(|shot| shot.included).count();
        Ok(())
    }

    /// Put words and private agent notes back next to the corresponding
    /// screenshot even when the user has rearranged the live board.
    pub fn apply_narration(
        &mut self,
        aligned: crate::sections::AlignedTranscript,
        mut personalize: impl FnMut(String) -> String,
    ) {
        for (index, text) in aligned.notes {
            if let Some(shot) = self.shots.get_mut(index) {
                shot.agent_notes.push(text);
            } else {
                self.trailing_agent_notes.push(text);
            }
        }
        let mut words = aligned.section_texts.into_iter().map(|text| {
            if text.trim().is_empty() {
                text
            } else {
                personalize(text)
            }
        });
        for shot in &mut self.shots {
            let narration = words.next().unwrap_or_default();
            if shot.narration.trim().is_empty() {
                shot.narration = narration;
            }
        }
        if self.trailing_narration.trim().is_empty() {
            self.trailing_narration = words.collect::<Vec<_>>().join("\n\n");
        }
    }

    /// The text version of the board deliberately excludes the private
    /// write-up notes and any screenshot omitted from the spoken document.
    pub fn history_text(&self) -> String {
        let mut parts = vec![String::new()];
        for shot in &self.shots {
            if !shot.narration.trim().is_empty() {
                let section = parts.last_mut().expect("initial section");
                if !section.is_empty() {
                    section.push_str("\n\n");
                }
                section.push_str(shot.narration.trim());
            }
            if shot.included {
                parts.push(String::new());
            }
        }
        let tail = parts.last_mut().expect("final section");
        if !tail.is_empty() && !self.trailing_narration.trim().is_empty() {
            tail.push_str("\n\n");
        }
        tail.push_str(self.trailing_narration.trim());
        crate::marked_text(&parts, parts.len() - 1)
    }

    pub fn refresh_spoken(&mut self, result: &WalkthroughResult) -> Result<()> {
        self.read_spoken(&result.markdown)
    }

    fn read_spoken(&mut self, markdown: &Path) -> Result<()> {
        let text = fs::read_to_string(markdown)?;
        if let Some(v) = self.writeup_versions.first_mut() {
            v.markdown.clone_from(&text);
        }
        if self.active_writeup_version.unwrap_or(1) == 1 {
            self.writeup_markdown = text;
        }
        Ok(())
    }

    pub fn require_editable(&self) -> Result<()> {
        if self.status == "interrupted" {
            return Err(WalkthroughError::invalid_input("Recover this draft first"));
        }
        Ok(())
    }

    /// The renderer owns the file paths. An edit may only reorder known IDs,
    /// change the words, or toggle a screenshot.
    pub fn review(&mut self, patch: &Value) -> Result<bool> {
        self.require_editable()?;
        let stale = || WalkthroughError::invalid_input("The document changed; reopen Review");
        // A storyboard can stay open while another editor saves. Compare
        // narration, order and visibility, including omitted screenshots.
        if let Some(original) = patch.get("expectedSpoken") {
            let shots = original["shots"].as_array().ok_or_else(stale)?;
            if original["trailingNarration"].as_str() != Some(self.trailing_narration.as_str())
                || shots.len() != self.shots.len()
                || shots.iter().zip(&self.shots).any(|(saved, current)| {
                    saved["id"].as_str() != Some(current.id.as_str())
                        || saved["narration"].as_str() != Some(current.narration.as_str())
                        || saved["included"].as_bool() != Some(current.included)
                })
            {
                return Err(stale());
            }
        }
        let mut changed = false;
        if let Some(title) = patch["title"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            changed = self.title != title;
            self.title = title.into();
        }
        if let Some(text) = patch["trailingNarration"].as_str() {
            changed |= self.trailing_narration != text;
            self.trailing_narration = text.into();
        }
        if let Some(items) = patch.get("shots") {
            let items = items.as_array().ok_or_else(stale)?;
            let mut known: std::collections::HashMap<_, _> = std::mem::take(&mut self.shots)
                .into_iter()
                .map(|s| (s.id.clone(), s))
                .collect();
            self.shot_count = 0;
            for item in items {
                let mut shot = known
                    .remove(item["id"].as_str().ok_or_else(stale)?)
                    .ok_or_else(stale)?;
                let default_title = shot.title.trim().is_empty()
                    || crate::markdown::is_default_step_caption(
                        &shot.title,
                        shot.step_number as usize,
                    );
                shot.narration = item["narration"].as_str().ok_or_else(stale)?.into();
                shot.included = item["included"].as_bool().unwrap_or(true);
                if shot.included {
                    self.shot_count += 1;
                    shot.step_number = self.shot_count as u32;
                    if default_title {
                        shot.title = format!("Step {}", shot.step_number);
                    }
                }
                if item.get("imageDataUrl").is_none() && shot.image_path.is_some() {
                    shot.image_data_url = None;
                }
                self.shots.push(shot);
            }
            // While recording the user can undo or remove a capture. Once
            // finished, Review only toggles visibility and must include all IDs.
            if !known.is_empty() && !matches!(self.status.as_str(), "capturing" | "paused") {
                return Err(stale());
            }
            changed = true;
        }
        if let Some(fmt) = patch["exportFormat"].as_str() {
            self.export_format = fmt.into();
        }
        if let Some(version) = patch["activeWriteupVersion"].as_u64() {
            let item = self
                .writeup_versions
                .iter()
                .find(|v| u64::from(v.version) == version)
                .ok_or_else(stale)?;
            self.active_writeup_version = Some(item.version);
            self.writeup_markdown.clone_from(&item.markdown);
        }
        if let Some(text) = patch["writeupMarkdown"].as_str()
            && text != self.writeup_markdown
        {
            if self.active_writeup_version.unwrap_or(1) != 1 || !self.shots.is_empty() {
                return Err(WalkthroughError::invalid_input(
                    "Edit the selected document in Review",
                ));
            }
            self.writeup_markdown = text.into();
            self.trailing_narration = text
                .strip_prefix(&format!("# {}\n", self.title))
                .unwrap_or(text)
                .trim()
                .into();
            if let Some(v) = self.writeup_versions.first_mut() {
                v.markdown = text.into();
            }
            changed = true;
        }
        Ok(changed)
    }

    /// Edit just the selected write-up. Require the exact original text so a
    /// stale editor cannot overwrite a revision made in a different window.
    pub fn edit_writeup(
        &mut self,
        folder: &Path,
        patch: &Value,
        prefs: &WalkthroughSettings,
    ) -> Result<()> {
        let stale = || WalkthroughError::invalid_input("The document changed; reopen Review");
        let expected = patch["expectedMarkdown"].as_str().ok_or_else(stale)?;
        let version = patch["activeWriteupVersion"].as_u64().ok_or_else(stale)?;
        let idx = self
            .writeup_versions
            .iter()
            .position(|v| u64::from(v.version) == version)
            .filter(|&i| i > 0 && self.writeup_versions[i].markdown == expected)
            .ok_or_else(stale)?;
        let archived = self
            .saved_writeup(folder, self.writeup_versions[idx].version)?
            .version;
        // Manual edits are already Markdown. Parsing an agent response here
        // would strip fences, image titles and references to earlier markup.
        let text = patch["writeupMarkdown"]
            .as_str()
            .ok_or_else(stale)?
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let text = text.trim_start_matches('\n').trim_end();
        if !text.chars().any(char::is_alphanumeric) {
            return Err(WalkthroughError::invalid_input(
                "Enter some words for this write-up",
            ));
        }
        let mut allowed: std::collections::HashSet<_> =
            self.shot_names(folder)?.into_iter().collect();
        let images = crate::markdown::image_regex();
        // An older write-up can refer to images no longer on the spoken board.
        for line in expected.lines() {
            for image in images.find_iter(line) {
                if let Some(file) = library::write_up_shot(folder, image.as_str())
                    && let Some(name) = file.file_name().and_then(|n| n.to_str())
                {
                    allowed.insert(name.to_owned());
                }
            }
        }
        for line in text.lines() {
            for image in images.find_iter(line) {
                let valid = library::write_up_shot(folder, image.as_str()).is_some_and(|file| {
                    file.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| allowed.contains(name))
                });
                if !valid {
                    return Err(WalkthroughError::invalid_input(
                        "An image is missing or outside this walkthrough. Check its Markdown link.",
                    ));
                }
            }
        }
        library::save_write_up(folder, text, archived, prefs.walkthrough_page_size)?;
        self.active_writeup_version = Some(self.writeup_versions[idx].version);
        text.clone_into(&mut self.writeup_versions[idx].markdown);
        text.clone_into(&mut self.writeup_markdown);
        Ok(())
    }

    /// Keep the original image for older write-ups and the original manifest.
    /// Only return a replacement UI snapshot after all current outputs commit.
    pub fn save_markup(
        &self,
        folder: &Path,
        prefs: &WalkthroughSettings,
        shot_id: &str,
        png: &[u8],
        summary: String,
    ) -> Result<Self> {
        self.require_editable()?;
        if storage::is_symlink(folder) {
            return Err(WalkthroughError::invalid_input("Unsafe walkthrough folder"));
        }
        let mut updated = self.clone();
        let shot = updated
            .shots
            .iter_mut()
            .find(|s| s.id == shot_id)
            .ok_or_else(|| WalkthroughError::invalid_input("Screenshot not found"))?;
        // Check the pixel data too. A signature alone accepts truncated files.
        crate::RgbaImage::from_png_bytes(png)?;
        let image = storage::save_frame(folder, shot.step_number.saturating_add(1), png)?;
        shot.image_data_url = None;
        shot.image_path = Some(image.display().to_string());
        shot.annotation_summary = summary;
        let result = if updated.status == "ready" {
            updated.spoken_document(folder).and_then(|doc| {
                library::publish_review(
                    folder,
                    &doc,
                    &DocumentFormat::from_settings(prefs),
                    prefs.walkthrough_page_size,
                    |stage| {
                        updated.read_spoken(&stage.join(storage::MARKDOWN_NAME))?;
                        updated.save_metadata(stage)?;
                        Ok(Some(META))
                    },
                )
            })
        } else {
            updated.save_metadata(folder)
        };
        if let Err(err) = result {
            let _ = fs::remove_file(image);
            return Err(err);
        }
        Ok(updated)
    }

    fn spoken_document(&self, folder: &Path) -> Result<Walkthrough> {
        let old = if folder.join(storage::MANIFEST_NAME).exists() {
            local_file(folder, storage::MANIFEST_NAME)?;
            Some(storage::load_document(folder)?)
        } else {
            None
        };
        let mut sections = Vec::new();
        for shot in &self.shots {
            let image = shot
                .image_path
                .as_deref()
                .map(|p| desktop_shot(folder, Path::new(p)))
                .transpose()?;
            let notes = if shot.agent_notes.is_empty() {
                old.as_ref()
                    .and_then(|doc| {
                        doc.sections.iter().find(|s| {
                            image.is_some()
                                && s.shot.as_ref().or(s.omitted.as_ref()) == image.as_ref()
                        })
                    })
                    .map(|s| s.notes.clone())
                    .unwrap_or_default()
            } else {
                shot.agent_notes.clone()
            };
            let trimmed_title = shot.title.trim();
            let caption = if trimmed_title.is_empty()
                || crate::markdown::is_placeholder_step_title(trimmed_title)
            {
                None
            } else {
                Some(trimmed_title.to_owned())
            };
            sections.push(Section {
                text: shot.narration.clone(),
                kept_at_s: Some(shot.timestamp_sec),
                shot: if shot.included { image.clone() } else { None },
                omitted: if shot.included { None } else { image },
                caption,
                notes,
            });
        }
        let mut tail = Section::new(&self.trailing_narration, None, None);
        if self.shots.is_empty() && tail.text.is_empty() && library::legacy_id(&self.id) {
            let spoken = self
                .writeup_versions
                .first()
                .map_or(&self.writeup_markdown, |v| &v.markdown);
            tail.text = spoken
                .strip_prefix(&format!("# {}\n", self.title))
                .unwrap_or(spoken)
                .trim()
                .into();
        }
        if !self.trailing_agent_notes.is_empty() {
            tail.notes.clone_from(&self.trailing_agent_notes);
        } else if let Some(old) = old {
            tail.notes = old
                .sections
                .into_iter()
                .filter(|s| s.shot.is_none() && s.omitted.is_none())
                .flat_map(|s| s.notes)
                .collect();
        }
        sections.push(tail);
        Ok(Walkthrough {
            started_at: storage::parse_timestamp(&self.created_at)?,
            duration_s: self.duration_sec as f64,
            sections,
            number: self
                .reference
                .as_deref()
                .and_then(library::parse_ref_number),
            title: Some(self.title.clone()),
        })
    }

    pub fn publish(&self, folder: &Path, prefs: &WalkthroughSettings) -> Result<WalkthroughResult> {
        publish_spoken(
            folder,
            &self.spoken_document(folder)?,
            &DocumentFormat::from_settings(prefs),
            prefs.walkthrough_page_size,
        )
    }

    fn saved_folder(&self, captures: &Path) -> Result<PathBuf> {
        if self.status != "ready" {
            return Err(WalkthroughError::invalid_input(
                "Choose a completed walkthrough.",
            ));
        }
        self.capture_folder(captures)
    }

    fn capture_folder(&self, captures: &Path) -> Result<PathBuf> {
        if !(storage::is_valid_folder_name(&self.id) || library::legacy_id(&self.id)) {
            return Err(WalkthroughError::invalid_input(
                "Invalid walkthrough folder",
            ));
        }
        let folder = dunce::canonicalize(captures)?.join(&self.id);
        // A capture can be replaced with a directory junction after the library was loaded.
        if storage::is_symlink(&folder) || dunce::canonicalize(&folder)? != folder {
            return Err(WalkthroughError::invalid_input(
                "Invalid walkthrough folder",
            ));
        }
        Ok(folder)
    }

    fn saved_writeup(&self, folder: &Path, version: u32) -> Result<library::WriteUpVersionInfo> {
        let stale = || WalkthroughError::invalid_input("The document changed. Reopen Review.");
        let index = self
            .writeup_versions
            .iter()
            .position(|v| v.version == version)
            .filter(|&i| i > 0)
            .ok_or_else(stale)?;
        // The UI numbers versions consecutively, even if an archive was removed.
        let selected = library::write_up_versions(folder)
            .into_iter()
            .nth(index - 1)
            .ok_or_else(stale)?;
        let (md, _, _) = crate::write_up::write_up_names(selected.version);
        if fs::read_to_string(local_file(folder, &md)?)?.trim()
            != self.writeup_versions[index].markdown.trim()
        {
            return Err(stale());
        }
        Ok(selected)
    }

    /// A previous write-up can still point to the PNG from before a markup edit.
    /// Only standalone image lines from that saved version can name those files.
    fn writeup_screenshots(&self, captures: &Path, version: u32) -> Result<Vec<PathBuf>> {
        let folder = self.saved_folder(captures)?;
        let selected = self.saved_writeup(&folder, version)?;
        let markdown = &self.writeup_versions[selected.display_index].markdown;
        let mut seen = std::collections::HashSet::new();
        Ok(library::write_up_parts(markdown)
            .into_iter()
            .filter_map(|(_, line)| library::write_up_shot(&folder, &line))
            .filter(|path| seen.insert(path.clone()))
            .filter(|path| dunce::canonicalize(path).is_ok_and(|file| file == *path))
            .collect())
    }

    pub fn writeup_previews(
        &self,
        captures: &Path,
        version: u32,
        encode: impl Fn(&[u8]) -> String,
    ) -> Result<Vec<WriteupScreenshot>> {
        let mut previews = Vec::new();
        for file in self.writeup_screenshots(captures, version)? {
            let shot_id = self
                .shots
                .iter()
                .find(|s| {
                    s.image_path
                        .as_deref()
                        .and_then(|p| Path::new(p).file_name())
                        == file.file_name()
                })
                .map(|s| s.id.clone());
            let image_data_url = if shot_id.is_some() {
                None
            } else {
                let png = read_screenshot_png(&file)?;
                let image = crate::RgbaImage::from_png_bytes(&png)?;
                let thumbnail = image.walkthrough_thumbnail()?;
                Some(format!(
                    "data:image/png;base64,{}",
                    encode(thumbnail.as_deref().unwrap_or(&png))
                ))
            };
            previews.push(WriteupScreenshot {
                id: file
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                shot_id,
                image_data_url,
            });
        }
        Ok(previews)
    }

    /// Load the full-size image only on demand, using the same file checks as Copy.
    pub fn screenshot_data_url(
        &self,
        captures: &Path,
        version: u32,
        shot_id: &str,
        encode: impl Fn(&[u8]) -> String,
    ) -> Result<String> {
        let file = self.saved_screenshot(captures, version, shot_id)?;
        let png = read_screenshot_png(&file)?;
        Ok(format!("data:image/png;base64,{}", encode(&png)))
    }

    /// Resolve the stable storyboard ID or a write-up image's stem. An omitted
    /// screenshot remains available for copying while reviewing the spoken guide.
    pub fn saved_screenshot(
        &self,
        captures: &Path,
        version: u32,
        shot_id: &str,
    ) -> Result<PathBuf> {
        let missing = || WalkthroughError::invalid_input("Screenshot unavailable. Reopen Review.");
        if version != 1 {
            return self
                .writeup_screenshots(captures, version)?
                .into_iter()
                .find(|path| path.file_stem().and_then(|s| s.to_str()) == Some(shot_id))
                .ok_or_else(missing);
        }
        let folder = self.saved_folder(captures)?;
        let name = self
            .shots
            .iter()
            .find(|s| s.id == shot_id)
            .and_then(|s| s.image_path.as_deref())
            .and_then(|p| Path::new(p).file_name()?.to_str())
            .ok_or_else(missing)?;
        let file = local_file(&folder, name)?;
        if dunce::canonicalize(&file)? != file {
            return Err(missing());
        }
        if library::legacy_id(&self.id) && !folder.join(storage::MANIFEST_NAME).exists() {
            if !storage::is_valid_shot_name(name) && !library::legacy_shot(name) {
                return Err(missing());
            }
        } else if !storage::load_document(&folder)?
            .sections
            .iter()
            .any(|section| section.shot.as_ref().or(section.omitted.as_ref()) == Some(&file))
        {
            return Err(missing());
        }
        Ok(file)
    }

    /// Resolve an existing file without regenerating a missing export. Only the
    /// captures root, a validated guide ID and standard document names form the path.
    pub fn saved_document(
        &self,
        captures: &Path,
        version: u32,
        action: WalkthroughDocumentAction,
    ) -> Result<PathBuf> {
        if self.status == "interrupted"
            && action == WalkthroughDocumentAction::Reveal
            && version == 1
        {
            return local_file(&self.capture_folder(captures)?, storage::DRAFT_NAME);
        }
        let folder = self.saved_folder(captures)?;
        let (md, pdf, docx) = if version == 1 {
            (
                storage::MARKDOWN_NAME.to_owned(),
                storage::PDF_NAME.to_owned(),
                storage::DOCX_NAME.to_owned(),
            )
        } else {
            crate::write_up::write_up_names(self.saved_writeup(&folder, version)?.version)
        };
        let name = match action {
            WalkthroughDocumentAction::OpenMarkdown => md,
            WalkthroughDocumentAction::OpenWord => docx,
            WalkthroughDocumentAction::OpenPdf | WalkthroughDocumentAction::Reveal => pdf,
        };
        let file = local_file(&folder, &name)?;
        if dunce::canonicalize(&file)? != file {
            return Err(WalkthroughError::invalid_input(
                "Invalid walkthrough document",
            ));
        }
        Ok(file)
    }

    /// Version 1 is always the original. The latest write-up has no numeric suffix.
    pub fn result(
        &self,
        folder: &Path,
        version: Option<u32>,
        prefs: &WalkthroughSettings,
    ) -> Result<WalkthroughResult> {
        self.require_editable()?;
        let requested = version.or(self.active_writeup_version).unwrap_or(1);
        let spoken = load_result(folder, true, None)
            .and_then(check_word)
            .or_else(|_| self.publish(folder, prefs))?;
        if requested == 1 {
            return Ok(spoken);
        }
        let idx = self
            .writeup_versions
            .iter()
            .position(|v| v.version == requested)
            .filter(|&i| i > 0)
            .ok_or_else(|| WalkthroughError::invalid_input("Unknown write-up version"))?;
        let archived = if crate::write_up::written_up(folder) {
            self.saved_writeup(folder, requested)?.version
        } else {
            // Early desktop metadata predates on-disk write-up archives.
            (idx + 1 < self.writeup_versions.len()).then_some(idx as u32)
        };
        if let Ok(result) = load_result(folder, false, archived).and_then(check_word)
            && result.written_up
            && fs::read_to_string(&result.markdown)?.trim()
                == self.writeup_versions[idx].markdown.trim()
        {
            return Ok(result);
        }
        // Older desktop versions stored write-ups only in metadata.
        let text = &self.writeup_versions[idx].markdown;
        let (md, look) = parse_document_text(text, &self.shot_names(folder)?);
        publish_write_up(
            &spoken,
            &md,
            &look,
            prefs.walkthrough_page_size,
            archived,
            false,
        )
    }

    pub fn shot_names(&self, folder: &Path) -> Result<Vec<String>> {
        Ok(storage::load_document(folder)?
            .sections
            .into_iter()
            .filter_map(|s| s.shot)
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect())
    }

    pub fn export(
        &self,
        result: &WalkthroughResult,
        format: &str,
        output: Option<&str>,
    ) -> Result<WalkthroughExportOutcome> {
        let (ext, source) = match format.to_ascii_lowercase().as_str() {
            "pdf" => ("pdf", result.pdf.clone()),
            "docx" | "word" => ("docx", result.docx_path()),
            "md" | "markdown" => ("md", result.markdown.clone()),
            _ => {
                return Err(WalkthroughError::invalid_input(
                    "Unsupported walkthrough export format",
                ));
            }
        };
        let mut target = source.clone();
        if let Some(output) = output.filter(|p| !p.trim().is_empty()) {
            target = PathBuf::from(output);
            if target.is_dir() || target.extension().is_none() {
                target.push(source.file_name().unwrap_or_default());
            }
            if target != source {
                if target.parent() == source.parent() {
                    return Err(WalkthroughError::invalid_input(
                        "Choose a destination outside the walkthrough folder",
                    ));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                if ext == "md" {
                    storage::atomic_write_bytes(&target, result.clipboard_text.as_bytes())?;
                } else {
                    fs::copy(&source, &target)?;
                }
            }
        }
        Ok(WalkthroughExportOutcome {
            walkthrough_id: self.id.clone(),
            format: ext.into(),
            output_path: target.display().to_string(),
            file_name: target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            bytes_written: fs::metadata(&target)?.len(),
            content: if ext == "md" {
                Some(fs::read_to_string(target)?)
            } else {
                None
            },
        })
    }
}

fn check_word(result: WalkthroughResult) -> Result<WalkthroughResult> {
    let file = result.docx_path();
    local_file(
        &result.folder,
        file.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default(),
    )?;
    Ok(result)
}
