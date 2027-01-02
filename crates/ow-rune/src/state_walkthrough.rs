//! Domain-specific Walkthrough / Snap / Ink state owned by the Walkthroughs module.

use ow_automation::actions::t3_code;
use ow_core::WalkthroughCopyFormat;
use ow_meeting::screenshots::ScreenshotTarget;
use ow_walkthrough::desktop::{
    UiWalkthroughDetail, UiWalkthroughShot, UiWalkthroughWriteupVersion, WalkthroughExportOutcome,
    WriteupScreenshot,
};
use ow_walkthrough::library::{
    RetentionPolicy, WriteUpStyle, default_style, join_write_up, starter_styles, write_up_parts,
};
use ow_walkthrough::snap::Rect;
use ow_walkthrough::write_up::WalkthroughWriting;
use rune::TextEdit;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Supported actions on an interrupted Walkthrough draft.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WalkthroughDraftAction {
    Attach,
    Resume,
    Recover,
}

/// Active mode in Walkthrough Review (`Writeup` vs `Spoken`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ReviewViewMode {
    Writeup,
    #[default]
    Spoken,
}

/// Sub-view inside AI Write-up mode: rendered Markdown preview, editable storyboard, or raw Markdown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WriteupDisplayMode {
    Preview,
    #[default]
    Storyboard,
    Raw,
}

/// Vertical gap between storyboard cards in Walkthrough Review (points).
pub const STORYBOARD_ROW_GAP: f32 = 12.0;
/// Fallback height for a storyboard card before layout measurement completes (points).
pub const STORYBOARD_DEFAULT_ROW_HEIGHT: f32 = 170.0;
/// Pointer travel before a grip press lifts a storyboard card into an active drag (points).
pub const STORYBOARD_DRAG_SLOP: f32 = 3.0;
/// Maximum rubber-band overscroll past the first or last movable storyboard slot (points).
const STORYBOARD_RUBBER_BAND_LIMIT: f32 = 22.0;

fn rubber_band_clamp(val: f32, min: f32, max: f32, limit: f32) -> f32 {
    if val < min {
        let excess = min - val;
        min - (excess * limit) / (excess + limit)
    } else if val > max {
        let excess = val - max;
        max + (excess * limit) / (excess + limit)
    } else {
        val
    }
}

/// Which storyboard list owns an active drag-and-drop reorder gesture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StoryboardListKind {
    Spoken,
    Writeup,
}

/// Identifies the specific storyboard list instance (walkthrough, mode, and main vs library pane).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryboardDragScope {
    pub walkthrough_id: String,
    pub list_kind: StoryboardListKind,
    pub in_library: bool,
}

/// Live pointer drag-and-drop reorder state for Walkthrough Review storyboard rows.
#[derive(Clone, Debug, PartialEq)]
pub struct StoryboardDrag {
    pub scope: StoryboardDragScope,
    pub row_key: String,
    pub from: usize,
    pub to: usize,
    pub count: usize,
    pub dy: f32,
    pub last_pointer_dy: f32,
    pub active: bool,
    pub heights: Vec<f32>,
    pub start_scroll_y: f32,
    pub current_scroll_y: f32,
}

impl StoryboardDrag {
    #[must_use]
    pub fn new(
        scope: StoryboardDragScope,
        row_key: String,
        from: usize,
        count: usize,
        start_scroll_y: f32,
    ) -> Self {
        let scroll = if start_scroll_y.is_finite() {
            start_scroll_y
        } else {
            0.0
        };
        Self {
            scope,
            row_key,
            from,
            to: from,
            count,
            dy: 0.0,
            last_pointer_dy: 0.0,
            active: false,
            heights: vec![STORYBOARD_DEFAULT_ROW_HEIGHT; count],
            start_scroll_y: scroll,
            current_scroll_y: scroll,
        }
    }

    #[must_use]
    pub fn matches(
        &self,
        walkthrough_id: &str,
        list_kind: StoryboardListKind,
        in_library: bool,
        count: usize,
    ) -> bool {
        self.scope.walkthrough_id == walkthrough_id
            && self.scope.list_kind == list_kind
            && self.scope.in_library == in_library
            && self.count == count
            && self.from < count
    }

    #[must_use]
    pub fn height(&self, idx: usize) -> f32 {
        self.heights
            .get(idx)
            .copied()
            .filter(|h| h.is_finite() && *h > 1.0)
            .unwrap_or(STORYBOARD_DEFAULT_ROW_HEIGHT)
    }

    #[must_use]
    pub fn pitch(&self, idx: usize) -> f32 {
        self.height(idx) + STORYBOARD_ROW_GAP
    }

    /// Records the measured layout height for movable row `idx` and refreshes target/offset if active.
    pub fn update_height(&mut self, idx: usize, height: f32) -> bool {
        if idx >= self.heights.len() || !height.is_finite() || height <= 1.0 {
            return false;
        }
        if (self.heights[idx] - height).abs() < 0.25 {
            return false;
        }
        self.heights[idx] = height;
        if self.active { self.recompute() } else { false }
    }

    /// Advances the drag from an `on_drag` pointer update. Returns whether visible drag state changed.
    pub fn follow(&mut self, pointer_dy: f32, scroll_y: f32) -> bool {
        if !pointer_dy.is_finite() {
            return false;
        }
        self.last_pointer_dy = pointer_dy;
        if scroll_y.is_finite() {
            self.current_scroll_y = scroll_y;
        }
        let raw_dy = self.effective_dy();
        if !self.active {
            if raw_dy.abs() < STORYBOARD_DRAG_SLOP {
                return false;
            }
            self.active = true;
            self.recompute();
            return true;
        }
        self.recompute()
    }

    /// Compensates for viewport auto-scrolling during a held drag.
    pub fn sync_scroll(&mut self, scroll_y: f32) -> bool {
        if !scroll_y.is_finite() || (self.current_scroll_y - scroll_y).abs() < 0.1 {
            return false;
        }
        self.current_scroll_y = scroll_y;
        if self.active { self.recompute() } else { false }
    }

    #[must_use]
    fn effective_dy(&self) -> f32 {
        self.last_pointer_dy + (self.current_scroll_y - self.start_scroll_y)
    }

    #[must_use]
    fn slot_bounds(&self) -> (f32, f32) {
        let min_dy: f32 = (0..self.from).map(|i| self.pitch(i)).sum();
        let max_dy: f32 = (self.from + 1..self.count).map(|i| self.pitch(i)).sum();
        (if min_dy == 0.0 { 0.0 } else { -min_dy }, max_dy)
    }

    fn recompute(&mut self) -> bool {
        let prev = (self.to, self.dy.to_bits());
        let raw_dy = self.effective_dy();
        let (min_dy, max_dy) = self.slot_bounds();
        self.dy = rubber_band_clamp(raw_dy, min_dy, max_dy, STORYBOARD_RUBBER_BAND_LIMIT);

        let clamped = raw_dy.clamp(min_dy, max_dy);
        let mut to = self.from;
        if clamped > 0.0 {
            let mut acc = 0.0;
            for j in (self.from + 1)..self.count {
                let p = self.pitch(j);
                if clamped >= acc + p * 0.5 {
                    acc += p;
                    to = j;
                } else {
                    break;
                }
            }
        } else if clamped < 0.0 {
            let mut acc = 0.0;
            for j in (0..self.from).rev() {
                let p = self.pitch(j);
                if clamped <= -(acc + p * 0.5) {
                    acc += p;
                    to = j;
                } else {
                    break;
                }
            }
        }
        self.to = to;
        (self.to, self.dy.to_bits()) != prev
    }

    /// Vertical visual offset for movable row `index` during this drag (points).
    #[must_use]
    pub fn shift(&self, index: usize) -> f32 {
        if !self.active {
            return 0.0;
        }
        if index == self.from {
            self.dy
        } else if self.from < index && index <= self.to {
            -self.pitch(self.from)
        } else if self.to <= index && index < self.from {
            self.pitch(self.from)
        } else {
            0.0
        }
    }

    /// 1-based step number previewed on row `index` while dragging.
    #[must_use]
    pub fn display_number(&self, index: usize) -> usize {
        if !self.active {
            return index + 1;
        }
        if index == self.from {
            self.to + 1
        } else if self.from < index && index <= self.to {
            index
        } else if self.to <= index && index < self.from {
            index + 2
        } else {
            index + 1
        }
    }

    /// Top Y coordinate (inside the storyboard row list) of the target landing slot.
    #[must_use]
    pub fn target_slot_top(&self) -> f32 {
        let mut y = 0.0;
        if self.to <= self.from {
            for i in 0..self.to {
                y += self.pitch(i);
            }
        } else {
            for i in 0..=self.to {
                if i != self.from {
                    y += self.pitch(i);
                }
            }
        }
        y
    }

    /// Height of the target landing slot (matches the dragged card's height).
    #[must_use]
    pub fn target_slot_height(&self) -> f32 {
        self.height(self.from)
    }
}

/// Mode for the Walkthrough Prompt & Write-up Styles modal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromptModalMode {
    Edit,
    New,
    Redo,
}

/// Editable shot row in Spoken Review storyboard mode.
#[derive(Clone)]
pub struct DraftShotEdit {
    pub shot: UiWalkthroughShot,
    pub narration: TextEdit,
}

/// Editable `(words, image_line)` section row in AI Write-up Storyboard mode.
#[derive(Clone)]
pub struct WriteupRowEdit {
    pub key: u64,
    pub words: TextEdit,
    pub image_line: String,
    pub target: Option<String>,
}

/// Full-size screenshot zoom viewer modal state.
#[derive(Clone, Debug)]
pub struct ZoomShotState {
    pub walkthrough_id: String,
    pub version: u32,
    pub shot_id: String,
    pub title: String,
    pub media_key: String,
    pub loading: bool,
    pub error: Option<String>,
}

/// Prompt & Write-up Styles editor modal state (`Edit` / `New` / `Redo`).
pub struct PromptModalState {
    pub mode: PromptModalMode,
    pub selected_style_id: Option<String>,
    pub name_input: TextEdit,
    pub instructions_input: TextEdit,
    pub own_draft: String,
    pub naming: bool,
    pub deleting_confirm: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub redo_walkthrough_id: Option<String>,
}

/// A chosen agent/thread destination for one-click delivery on `Done` or Ready Card.
#[derive(Clone, Debug)]
pub struct PinnedDeliveryTarget {
    pub label: String,
    pub display_name: String,
    pub destination: ow_automation::actions::walkthrough::Destination,
}

impl PartialEq for PinnedDeliveryTarget {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.display_name == other.display_name
            && self.destination.target == other.destination.target
            && self.destination.folder == other.destination.folder
            && self.destination.thread_id == other.destination.thread_id
            && self.destination.thread_title == other.destination.thread_title
    }
}

impl Eq for PinnedDeliveryTarget {}

/// Physical monitor metadata for multi-monitor Snap screen switching.
#[derive(Clone, Debug)]
pub struct SnapDisplayInfo {
    pub index: usize,
    pub name: String,
    pub bounds: Rect,
    pub scale: f64,
    pub is_primary: bool,
}

/// Deferred confirmation action inside the Walkthrough Library modal.
#[derive(Clone, Debug)]
pub enum PendingLibraryAction {
    Close,
    Select(String),
    Refresh,
    Retention { days: u32, label: String },
}

/// Retention presets matching `WalkthroughLibraryModal.tsx`.
pub const RETENTION_PRESETS: &[(u32, &str)] = &[
    (0, "Forever"),
    (7, "1 week"),
    (30, "30 days"),
    (90, "90 days"),
    (365, "1 year"),
];

/// All clipboard copy formats in UI display order.
pub const COPY_FORMAT_CHOICES: &[(WalkthroughCopyFormat, &str, &str)] = &[
    (WalkthroughCopyFormat::Pdf, "pdf", "PDF"),
    (WalkthroughCopyFormat::AgentTask, "agent_task", "Agent"),
    (WalkthroughCopyFormat::Both, "both", "PDF + Markdown"),
    (WalkthroughCopyFormat::Agent, "markdown", "Markdown"),
    (WalkthroughCopyFormat::Word, "docx", "Word"),
];

#[must_use]
pub fn parse_copy_format(raw: &str) -> WalkthroughCopyFormat {
    match raw.trim().to_ascii_lowercase().as_str() {
        "docx" | "word" => WalkthroughCopyFormat::Word,
        "markdown" | "md" | "agent" => WalkthroughCopyFormat::Agent,
        "agent_task" => WalkthroughCopyFormat::AgentTask,
        "both" => WalkthroughCopyFormat::Both,
        _ => WalkthroughCopyFormat::Pdf,
    }
}

#[must_use]
pub const fn copy_format_key(fmt: WalkthroughCopyFormat) -> &'static str {
    match fmt {
        WalkthroughCopyFormat::Pdf => "pdf",
        WalkthroughCopyFormat::AgentTask => "agent_task",
        WalkthroughCopyFormat::Both => "both",
        WalkthroughCopyFormat::Agent => "markdown",
        WalkthroughCopyFormat::Word => "docx",
    }
}

#[must_use]
pub fn copy_format_label(raw: &str) -> &'static str {
    match parse_copy_format(raw) {
        WalkthroughCopyFormat::Pdf => "PDF",
        WalkthroughCopyFormat::AgentTask => "Agent",
        WalkthroughCopyFormat::Both => "PDF + Markdown",
        WalkthroughCopyFormat::Agent => "Markdown",
        WalkthroughCopyFormat::Word => "Word",
    }
}

#[must_use]
pub fn copy_confirmation_message(fmt: WalkthroughCopyFormat) -> String {
    match fmt {
        WalkthroughCopyFormat::AgentTask => {
            "Instructions copied. Paste them, then attach the PDF to your chat.".to_owned()
        }
        other => format!(
            "{} copied to the clipboard",
            copy_format_label(copy_format_key(other))
        ),
    }
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[must_use]
pub fn extract_image_target(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with("![") {
        return None;
    }
    let (_, after_bracket) = trimmed.split_once("](")?;
    let inside = after_bracket.strip_suffix(')')?.trim();
    let target = inside.split_whitespace().next()?;
    let clean = target.trim_start_matches('<').trim_end_matches('>');
    (!clean.is_empty()).then(|| clean.to_owned())
}

#[must_use]
pub fn style_for_instructions<'a>(
    instructions: &str,
    styles: &'a [WriteUpStyle],
) -> Option<&'a WriteUpStyle> {
    let trimmed = instructions.trim();
    if trimmed.is_empty() {
        return styles.first();
    }
    styles.iter().find(|s| s.instructions.trim() == trimmed)
}

#[must_use]
pub fn detail_versions(detail: &UiWalkthroughDetail) -> Vec<UiWalkthroughWriteupVersion> {
    if !detail.writeup_versions.is_empty() {
        return detail.writeup_versions.clone();
    }
    vec![UiWalkthroughWriteupVersion {
        version: 1,
        style: "As-spoken".to_owned(),
        created_at: detail.created_at.clone(),
        markdown: detail.writeup_markdown.clone(),
    }]
}

#[must_use]
pub fn active_writeup_version(detail: &UiWalkthroughDetail) -> u32 {
    let versions = &detail.writeup_versions;
    detail
        .active_writeup_version
        .filter(|v| versions.iter().any(|item| item.version == *v))
        .unwrap_or_else(|| versions.last().map_or(1, |v| v.version))
}

#[must_use]
pub fn version_markdown(detail: &UiWalkthroughDetail, version: u32) -> String {
    let versions = detail_versions(detail);
    versions
        .iter()
        .find(|v| v.version == version)
        .map(|v| v.markdown.clone())
        .unwrap_or_else(|| detail.writeup_markdown.clone())
}

#[must_use]
pub fn split_writeup_rows(markdown: &str, next_key: &mut u64) -> Vec<WriteupRowEdit> {
    write_up_parts(markdown)
        .into_iter()
        .map(|(words, image_line)| {
            let key = *next_key;
            *next_key = next_key.wrapping_add(1);
            let target = extract_image_target(&image_line);
            WriteupRowEdit {
                key,
                words: TextEdit::new(&words),
                image_line,
                target,
            }
        })
        .collect()
}

/// Rewrite standalone Markdown image lines (`![alt](target)`) into clean
/// italicized blockquotes so `markdown_view` renders raw-document previews
/// gracefully when screenshots are not interleaved beside them.
#[must_use]
pub fn markdown_preview_text(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    for (idx, line) in markdown.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(target) = extract_image_target(line) {
            let trimmed = line.trim();
            let alt = trimmed
                .strip_prefix("![")
                .and_then(|rest| rest.split_once("]("))
                .map(|(a, _)| a.trim())
                .unwrap_or("");
            if alt.is_empty() {
                out.push_str(&format!("> *Screenshot: `{target}`*"));
            } else {
                out.push_str(&format!("> *Screenshot: {alt} (`{target}`)*"));
            }
        } else {
            out.push_str(line);
        }
    }
    out
}

pub struct WalkthroughDeepState {
    // Review & Storyboard editing state
    pub review_mode: ReviewViewMode,
    pub writeup_view_mode: WriteupDisplayMode,
    pub writeup_raw_mode: bool,
    pub synced_detail_id: Option<String>,
    pub synced_writeup_version: Option<u32>,
    pub draft_shots: Vec<DraftShotEdit>,
    pub draft_tail: TextEdit,
    pub draft_writeup_expected: String,
    pub draft_writeup_rows: Vec<WriteupRowEdit>,
    pub draft_writeup_raw: TextEdit,
    pub next_row_key: u64,
    pub saving: bool,
    pub copy_busy: bool,
    pub redo_style_picker_open: bool,
    pub delete_confirm_id: Option<String>,
    pub last_export: Option<WalkthroughExportOutcome>,
    pub writeup_screenshots: HashMap<(String, u32), Vec<WriteupScreenshot>>,
    pub writeup_screenshots_error: Option<String>,
    pub storyboard_drag: Option<StoryboardDrag>,
    pub last_reordered_row_key: Option<String>,
    pub storyboard_scroll_y: f32,
    pub library_review_scroll_y: f32,

    // Active AI Write-up operation state
    pub writing_job: Option<WalkthroughWriting>,
    pub local_writeup_op: Option<String>,
    pub writing_error: Option<String>,
    pub finishing: bool,

    // Full-size Screenshot Zoom Viewer
    pub zoom_shot: Option<ZoomShotState>,
    pub loading_markup: bool,

    // Searchable Walkthrough Library modal
    pub library_open: bool,
    pub library_query: TextEdit,
    pub library_selected_id: Option<String>,
    pub library_loading: bool,
    pub retention: Option<RetentionPolicy>,
    pub pending_library_action: Option<PendingLibraryAction>,

    // Write-up styles & Prompt editor modal
    pub styles: Vec<WriteUpStyle>,
    pub styles_loaded: bool,
    pub prompt_modal: Option<PromptModalState>,

    // Send to Agent popover (with T3 Code recent threads)
    pub send_loading_options: bool,
    pub send_loading_threads: bool,
    pub send_threads: Vec<t3_code::Thread>,
    pub send_threads_error: Option<String>,
    pub send_selected_target: Option<String>,
    pub send_busy: bool,
    pub send_error: Option<String>,

    // Draft recovery state
    pub draft_busy: Option<WalkthroughDraftAction>,
    pub draft_error: Option<String>,
    pub draft_delete_confirm: bool,

    // Snap & Live Ink backend sync
    pub snap_countdown_secs: u8,
    pub snap_countdown_id: Option<String>,
    pub snap_mode_menu_open: bool,
    pub snap_meeting_target: Option<ScreenshotTarget>,
    pub snap_window_targets: Vec<Rect>,
    pub snap_displays: Vec<SnapDisplayInfo>,
    pub snap_selected_display: usize,
    pub snap_ready_emitted: bool,
    pub saving_snap_for: Option<String>,
    pub ink_error: Option<String>,

    // Walkthrough Ready hydration & popover state
    pub ready_hydrated_key: Option<(String, u32)>,
    pub ready_send_target: Option<String>,
    pub ready_receipt_label: Option<String>,

    // Streamlined sidebar & Done delivery state
    pub expanded_live_shot_id: Option<String>,
    pub done_delivery_open: bool,
    pub done_destination: Option<PinnedDeliveryTarget>,
    pub last_sent_target: Option<PinnedDeliveryTarget>,
    pub pending_auto_send: Option<(String, PinnedDeliveryTarget)>,
    pub setup_options_open: bool,
    pub column_excluded_from_capture: Option<bool>,

    // Cached saved document paths for native OS `El::drag_out` from Review & Library
    pub review_doc_key: Option<(String, u32)>,
    pub review_pdf_path: Option<std::path::PathBuf>,
    pub review_docx_path: Option<std::path::PathBuf>,
    pub review_md_path: Option<std::path::PathBuf>,
    pub review_annotation: Option<ow_db::history::RecordAnnotation>,
    pub last_dirty_synced: bool,

    // Safe fallback edit buffer so `on_edit` closures never panic
    pub fallback_edit: TextEdit,
}

impl Default for WalkthroughDeepState {
    fn default() -> Self {
        let mut initial_styles = vec![default_style()];
        initial_styles.extend(starter_styles());
        Self {
            review_mode: ReviewViewMode::Spoken,
            writeup_view_mode: WriteupDisplayMode::Storyboard,
            writeup_raw_mode: false,
            synced_detail_id: None,
            synced_writeup_version: None,
            draft_shots: Vec::new(),
            draft_tail: TextEdit::new(""),
            draft_writeup_expected: String::new(),
            draft_writeup_rows: Vec::new(),
            draft_writeup_raw: TextEdit::new(""),
            next_row_key: 1,
            saving: false,
            copy_busy: false,
            redo_style_picker_open: false,
            delete_confirm_id: None,
            last_export: None,
            writeup_screenshots: HashMap::new(),
            writeup_screenshots_error: None,
            storyboard_drag: None,
            last_reordered_row_key: None,
            storyboard_scroll_y: 0.0,
            library_review_scroll_y: 0.0,
            writing_job: None,
            local_writeup_op: None,
            writing_error: None,
            finishing: false,
            zoom_shot: None,
            loading_markup: false,
            library_open: false,
            library_query: TextEdit::new(""),
            library_selected_id: None,
            library_loading: false,
            retention: None,
            pending_library_action: None,
            styles: initial_styles,
            styles_loaded: false,
            prompt_modal: None,
            send_loading_options: false,
            send_loading_threads: false,
            send_threads: Vec::new(),
            send_threads_error: None,
            send_selected_target: None,
            send_busy: false,
            send_error: None,
            draft_busy: None,
            draft_error: None,
            draft_delete_confirm: false,
            snap_countdown_secs: 0,
            snap_countdown_id: None,
            snap_mode_menu_open: false,
            snap_meeting_target: None,
            snap_window_targets: Vec::new(),
            snap_displays: Vec::new(),
            snap_selected_display: 0,
            snap_ready_emitted: false,
            saving_snap_for: None,
            ink_error: None,
            ready_hydrated_key: None,
            ready_send_target: None,
            ready_receipt_label: None,
            expanded_live_shot_id: None,
            done_delivery_open: false,
            done_destination: None,
            last_sent_target: None,
            pending_auto_send: None,
            setup_options_open: false,
            column_excluded_from_capture: None,
            review_doc_key: None,
            review_pdf_path: None,
            review_docx_path: None,
            review_md_path: None,
            review_annotation: None,
            last_dirty_synced: false,
            fallback_edit: TextEdit::new(""),
        }
    }
}

impl WalkthroughDeepState {
    #[must_use]
    pub fn effective_styles(&self) -> &[WriteUpStyle] {
        &self.styles
    }

    #[must_use]
    pub fn is_synced_with(&self, detail: &UiWalkthroughDetail) -> bool {
        self.synced_detail_id.as_deref() == Some(detail.id.as_str())
    }

    #[must_use]
    pub fn effective_review_mode(&self, detail: &UiWalkthroughDetail) -> ReviewViewMode {
        if detail.writeup_versions.len() <= 1 {
            return ReviewViewMode::Spoken;
        }
        if self.is_synced_with(detail) {
            self.review_mode
        } else {
            ReviewViewMode::Writeup
        }
    }

    /// Synchronize editable review buffers from `detail`.
    /// When `switch_mode` is true, picks `Writeup` if multiple versions exist else `Spoken`.
    pub fn sync_from_detail(&mut self, detail: &UiWalkthroughDetail, switch_mode: bool) {
        self.storyboard_drag = None;
        self.last_reordered_row_key = None;
        let new_id = self.synced_detail_id.as_deref() != Some(detail.id.as_str());
        if new_id {
            self.library_selected_id = Some(detail.id.clone());
            self.review_annotation = None;
            self.last_export = None;
        }
        self.synced_detail_id = Some(detail.id.clone());
        self.draft_shots = detail
            .shots
            .iter()
            .cloned()
            .map(|shot| {
                let narration = TextEdit::new(&shot.narration);
                DraftShotEdit { shot, narration }
            })
            .collect();
        self.draft_tail = TextEdit::new(&detail.trailing_narration);

        let ver = active_writeup_version(detail);
        let md = version_markdown(detail, ver);
        self.synced_writeup_version = Some(ver);
        self.draft_writeup_expected = md.clone();
        self.draft_writeup_rows = split_writeup_rows(&md, &mut self.next_row_key);
        self.draft_writeup_raw = TextEdit::new(&md);

        let versions = detail_versions(detail);
        if switch_mode || new_id {
            self.review_mode = if versions.len() > 1 {
                ReviewViewMode::Writeup
            } else {
                ReviewViewMode::Spoken
            };
            self.writeup_view_mode = WriteupDisplayMode::Storyboard;
            self.writeup_raw_mode = false;
            self.redo_style_picker_open = false;
            self.draft_error = None;
            self.draft_delete_confirm = false;
        } else if versions.len() <= 1 {
            self.review_mode = ReviewViewMode::Spoken;
        }
    }

    pub fn ensure_synced(&mut self, detail: &UiWalkthroughDetail) {
        let ver = active_writeup_version(detail);
        if !self.is_synced_with(detail) {
            self.sync_from_detail(detail, true);
        } else if self.synced_writeup_version != Some(ver) {
            let md = version_markdown(detail, ver);
            self.synced_writeup_version = Some(ver);
            self.draft_writeup_expected = md.clone();
            self.draft_writeup_rows = split_writeup_rows(&md, &mut self.next_row_key);
            self.draft_writeup_raw = TextEdit::new(&md);
        }
    }

    pub fn discard_draft(&mut self, detail: &UiWalkthroughDetail) {
        self.sync_from_detail(detail, false);
    }

    #[must_use]
    pub fn current_writeup_markdown(&self) -> String {
        if self.writeup_raw_mode {
            self.draft_writeup_raw.text.clone()
        } else {
            let pairs: Vec<(String, String)> = self
                .draft_writeup_rows
                .iter()
                .map(|r| (r.words.text.clone(), r.image_line.clone()))
                .collect();
            join_write_up(&pairs)
        }
    }

    #[must_use]
    pub fn is_spoken_dirty(&self, detail: &UiWalkthroughDetail) -> bool {
        if !self.is_synced_with(detail) {
            return false;
        }
        if self.draft_tail.text != detail.trailing_narration {
            return true;
        }
        if self.draft_shots.len() != detail.shots.len() {
            return true;
        }
        for (draft, orig) in self.draft_shots.iter().zip(detail.shots.iter()) {
            if draft.shot.id != orig.id
                || draft.shot.included != orig.included
                || draft.narration.text != orig.narration
            {
                return true;
            }
        }
        false
    }

    #[must_use]
    pub fn is_writeup_dirty(&self, detail: &UiWalkthroughDetail) -> bool {
        if !self.is_synced_with(detail) {
            return false;
        }
        let ver = active_writeup_version(detail);
        if ver <= 1 {
            return false;
        }
        let orig = version_markdown(detail, ver);
        if self.writeup_raw_mode {
            return self.draft_writeup_raw.text != orig;
        }
        let orig_parts = write_up_parts(&orig);
        if self.draft_writeup_rows.len() != orig_parts.len() {
            return true;
        }
        for (row, (orig_words, orig_line)) in self.draft_writeup_rows.iter().zip(orig_parts.iter())
        {
            if row.image_line != *orig_line || row.words.text != *orig_words {
                return true;
            }
        }
        false
    }

    #[must_use]
    pub fn is_dirty(&self, detail: &UiWalkthroughDetail) -> bool {
        match self.effective_review_mode(detail) {
            ReviewViewMode::Spoken => self.is_spoken_dirty(detail),
            ReviewViewMode::Writeup => self.is_writeup_dirty(detail),
        }
    }

    pub fn renumber_draft_shots(&mut self) {
        let mut step = 1u32;
        for row in &mut self.draft_shots {
            if row.shot.included {
                row.shot.step_number = step;
                step += 1;
            }
        }
    }

    pub fn move_draft_shot(&mut self, idx: usize, delta: isize) {
        let target = idx as isize + delta;
        if target < 0
            || (target as usize) >= self.draft_shots.len()
            || idx >= self.draft_shots.len()
        {
            return;
        }
        let moved = self.draft_shots.remove(idx);
        self.draft_shots.insert(target as usize, moved);
        self.renumber_draft_shots();
    }

    pub fn toggle_draft_shot(&mut self, shot_id: &str) {
        if let Some(row) = self.draft_shots.iter_mut().find(|r| r.shot.id == shot_id) {
            row.shot.included = !row.shot.included;
            self.renumber_draft_shots();
        }
    }

    pub fn move_writeup_row(&mut self, idx: usize, delta: isize) {
        let target = idx as isize + delta;
        if target < 0
            || (target as usize) >= self.draft_writeup_rows.len()
            || idx >= self.draft_writeup_rows.len()
        {
            return;
        }
        let moved = self.draft_writeup_rows.remove(idx);
        self.draft_writeup_rows.insert(target as usize, moved);
        let joined = self.current_writeup_markdown();
        self.draft_writeup_raw = TextEdit::new(&joined);
    }

    pub fn set_writeup_view_mode(&mut self, mode: WriteupDisplayMode) {
        if self.writeup_view_mode == mode {
            return;
        }
        self.storyboard_drag = None;
        match (self.writeup_raw_mode, mode) {
            (true, WriteupDisplayMode::Preview | WriteupDisplayMode::Storyboard) => {
                let md = self.draft_writeup_raw.text.clone();
                self.draft_writeup_rows = split_writeup_rows(&md, &mut self.next_row_key);
                self.writeup_raw_mode = false;
            }
            (false, WriteupDisplayMode::Raw) => {
                let joined = self.current_writeup_markdown();
                self.draft_writeup_raw = TextEdit::new(&joined);
                self.writeup_raw_mode = true;
            }
            _ => {}
        }
        self.writeup_view_mode = mode;
    }

    pub fn toggle_writeup_raw(&mut self) {
        if self.writeup_raw_mode {
            self.set_writeup_view_mode(WriteupDisplayMode::Storyboard);
        } else {
            self.set_writeup_view_mode(WriteupDisplayMode::Raw);
        }
    }

    #[must_use]
    pub fn shot_narration_mut(&mut self, shot_id: &str) -> &mut TextEdit {
        if let Some(row) = self.draft_shots.iter_mut().find(|r| r.shot.id == shot_id) {
            &mut row.narration
        } else {
            &mut self.fallback_edit
        }
    }

    #[must_use]
    pub fn writeup_row_mut(&mut self, row_key: u64) -> &mut TextEdit {
        if let Some(row) = self
            .draft_writeup_rows
            .iter_mut()
            .find(|r| r.key == row_key)
        {
            &mut row.words
        } else {
            &mut self.fallback_edit
        }
    }

    #[must_use]
    pub fn build_spoken_patch(&self) -> Value {
        let shots: Vec<Value> = self
            .draft_shots
            .iter()
            .map(|row| {
                json!({
                    "id": row.shot.id,
                    "narration": row.narration.text,
                    "included": row.shot.included,
                })
            })
            .collect();
        json!({
            "shots": shots,
            "trailingNarration": self.draft_tail.text,
        })
    }

    #[must_use]
    pub fn build_writeup_patch(&self, detail: &UiWalkthroughDetail) -> Option<Value> {
        let ver = active_writeup_version(detail);
        if ver <= 1 {
            return None;
        }
        let expected = version_markdown(detail, ver);
        let markdown = self.current_writeup_markdown();
        Some(json!({
            "activeWriteupVersion": ver,
            "writeupMarkdown": markdown,
            "expectedMarkdown": expected,
        }))
    }

    /// Open the Prompt & Write-up Styles editor modal.
    pub fn open_prompt_modal(
        &mut self,
        mode: PromptModalMode,
        current_instructions: &str,
        redo_walkthrough_id: Option<String>,
    ) {
        let styles = self.styles.clone();
        let initial = match mode {
            PromptModalMode::New => String::new(),
            PromptModalMode::Edit | PromptModalMode::Redo => {
                if current_instructions.trim().is_empty() {
                    styles
                        .first()
                        .map(|s| s.instructions.clone())
                        .unwrap_or_default()
                } else {
                    current_instructions.to_owned()
                }
            }
        };
        let matched = style_for_instructions(&initial, &styles).map(|s| s.id.clone());
        let own_draft = if matched.is_some() {
            String::new()
        } else {
            initial.clone()
        };
        self.prompt_modal = Some(PromptModalState {
            mode,
            selected_style_id: matched,
            name_input: TextEdit::new(""),
            instructions_input: TextEdit::new(&initial),
            own_draft,
            naming: mode == PromptModalMode::New,
            deleting_confirm: false,
            saving: false,
            error: None,
            redo_walkthrough_id,
        });
    }

    #[must_use]
    pub fn scroll_y(&self, in_library: bool) -> f32 {
        if in_library {
            self.library_review_scroll_y
        } else {
            self.storyboard_scroll_y
        }
    }

    /// Stores the storyboard scroll viewport's current vertical offset and updates any active drag
    /// in that viewport. Returns `true` when the active drag's visual offset or slot changed.
    pub fn set_scroll_y(&mut self, in_library: bool, y: f32) -> bool {
        let y = if y.is_finite() { y } else { 0.0 };
        if in_library {
            self.library_review_scroll_y = y;
        } else {
            self.storyboard_scroll_y = y;
        }
        self.storyboard_drag
            .as_mut()
            .filter(|drag| drag.scope.in_library == in_library)
            .is_some_and(|drag| drag.sync_scroll(y))
    }

    /// Clears an active storyboard drag if it belongs to the given viewport and row key.
    pub fn clear_drag_for_row(&mut self, in_library: bool, row_key: &str) -> bool {
        if self
            .storyboard_drag
            .as_ref()
            .is_some_and(|d| d.scope.in_library == in_library && d.row_key == row_key)
        {
            self.storyboard_drag = None;
            return true;
        }
        false
    }

    /// Active cancellation target if a write-up is currently running for `walkthrough_id` (or automatic).
    #[must_use]
    pub fn cancellable_writeup(&self, walkthrough_id: &str) -> Option<(String, String)> {
        if let Some(job) = &self.writing_job
            && job.id == walkthrough_id
            && !job.stopping
        {
            return Some((job.id.clone(), job.operation.clone()));
        }
        None
    }
}

pub(crate) fn parse_snap_mode(mode: &str) -> ow_core::WalkthroughSnapMode {
    match mode {
        "window" => ow_core::WalkthroughSnapMode::Window,
        "screen" | "full" => ow_core::WalkthroughSnapMode::Screen,
        "delayed" => ow_core::WalkthroughSnapMode::Delayed,
        _ => ow_core::WalkthroughSnapMode::Region,
    }
}

pub(crate) fn writing_label(job: &WalkthroughWriting) -> String {
    if job.stopping {
        return if job.section.is_some() {
            "Stopping transcription…"
        } else {
            "Stopping the write-up…"
        }
        .into();
    }
    if let Some(section) = &job.section {
        let stage = if section.cleaning {
            "Cleaning up"
        } else {
            "Transcribing"
        };
        return format!("{stage} section {} of {}…", section.index, section.total);
    }
    "Writing your walkthrough…".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_detail() -> UiWalkthroughDetail {
        UiWalkthroughDetail {
            id: "2026-12-29_14-00-00".into(),
            reference: Some("W-007".into()),
            title: "Configure Parakeet".into(),
            created_at: "2026-12-29T14:00:00Z".into(),
            shot_count: 2,
            duration_sec: 45,
            status: "ready".into(),
            export_format: "pdf".into(),
            writeup_markdown: "# Configure Parakeet\n\nOpen settings.\n\n![Settings](shot-1.png)\n\nPick CUDA.\n\n![CUDA](shot-2.png)".into(),
            writeup_versions: vec![
                UiWalkthroughWriteupVersion {
                    version: 1,
                    style: "As-spoken".into(),
                    created_at: "2026-12-29T14:00:00Z".into(),
                    markdown: "# Configure Parakeet\n\nRaw speech.".into(),
                },
                UiWalkthroughWriteupVersion {
                    version: 2,
                    style: "Walkthrough".into(),
                    created_at: "2026-12-29T14:01:00Z".into(),
                    markdown: "# Configure Parakeet\n\nOpen settings.\n\n![Settings](shot-1.png)\n\nPick CUDA.\n\n![CUDA](shot-2.png)".into(),
                },
            ],
            active_writeup_version: Some(2),
            shots: vec![
                UiWalkthroughShot {
                    id: "shot-1".into(),
                    step_number: 1,
                    timestamp_sec: 5.0,
                    title: "Step 1".into(),
                    narration: "Open settings.".into(),
                    agent_notes: Vec::new(),
                    window_title: "RustyWhisper".into(),
                    annotation_summary: String::new(),
                    aspect_color: "#0a84ff".into(),
                    included: true,
                    image_data_url: None,
                    image_path: None,
                },
                UiWalkthroughShot {
                    id: "shot-2".into(),
                    step_number: 2,
                    timestamp_sec: 20.0,
                    title: "Step 2".into(),
                    narration: "Pick CUDA.".into(),
                    agent_notes: Vec::new(),
                    window_title: "RustyWhisper".into(),
                    annotation_summary: String::new(),
                    aspect_color: "#30d158".into(),
                    included: true,
                    image_data_url: None,
                    image_path: None,
                },
            ],
            trailing_narration: "That completes setup.".into(),
            ..Default::default()
        }
    }

    #[test]
    fn spoken_review_edits_track_dirtiness_and_apply_to_domain_detail() {
        let mut detail = sample_detail();
        let mut deep = WalkthroughDeepState::default();
        deep.sync_from_detail(&detail, true);
        assert_eq!(deep.review_mode, ReviewViewMode::Writeup);
        assert!(!deep.is_dirty(&detail));

        deep.review_mode = ReviewViewMode::Spoken;
        assert!(!deep.is_dirty(&detail));

        deep.move_draft_shot(0, 1);
        assert_eq!(deep.draft_shots[0].shot.id, "shot-2");
        assert_eq!(deep.draft_shots[0].shot.step_number, 1);
        assert!(deep.is_dirty(&detail));

        deep.toggle_draft_shot("shot-1");
        assert!(!deep.draft_shots[1].shot.included);
        deep.shot_narration_mut("shot-2").text = "Choose CUDA acceleration.".into();
        deep.draft_tail.text = "Done!".into();

        let patch = deep.build_spoken_patch();
        let changed = detail.review(&patch).expect("valid spoken review patch");
        assert!(changed);
        assert_eq!(detail.shots[0].id, "shot-2");
        assert_eq!(detail.shots[0].narration, "Choose CUDA acceleration.");
        assert!(!detail.shots[1].included);
        assert_eq!(detail.shot_count, 1);
        assert_eq!(detail.trailing_narration, "Done!");

        deep.discard_draft(&detail);
        assert!(!deep.is_dirty(&detail));
    }

    #[test]
    fn writeup_storyboard_split_reorder_and_raw_toggle_roundtrip() {
        let detail = sample_detail();
        let mut deep = WalkthroughDeepState::default();
        deep.sync_from_detail(&detail, true);
        assert_eq!(deep.draft_writeup_rows.len(), 2);
        assert_eq!(
            deep.draft_writeup_rows[0].target.as_deref(),
            Some("shot-1.png")
        );
        assert_eq!(
            deep.draft_writeup_rows[1].target.as_deref(),
            Some("shot-2.png")
        );
        assert!(!deep.is_dirty(&detail));

        deep.move_writeup_row(0, 1);
        assert!(deep.is_dirty(&detail));
        assert_eq!(
            deep.draft_writeup_rows[0].target.as_deref(),
            Some("shot-2.png")
        );

        deep.toggle_writeup_raw();
        assert!(deep.writeup_raw_mode);
        assert_eq!(deep.writeup_view_mode, WriteupDisplayMode::Raw);
        assert!(deep.draft_writeup_raw.text.contains("![CUDA](shot-2.png)"));
        assert!(deep.is_dirty(&detail));

        deep.set_writeup_view_mode(WriteupDisplayMode::Preview);
        assert!(!deep.writeup_raw_mode);
        assert_eq!(deep.writeup_view_mode, WriteupDisplayMode::Preview);
        assert_eq!(
            deep.draft_writeup_rows[0].target.as_deref(),
            Some("shot-2.png")
        );
        assert!(
            markdown_preview_text("# Title\n![CUDA](shot-2.png)")
                .contains("> *Screenshot: CUDA (`shot-2.png`)*")
        );

        let patch = deep
            .build_writeup_patch(&detail)
            .expect("writeup patch for v2");
        assert_eq!(patch["activeWriteupVersion"], 2);
        assert_eq!(
            patch["expectedMarkdown"],
            detail.writeup_versions[1].markdown
        );
    }

    #[test]
    fn copy_formats_styles_and_prompt_modal_helpers() {
        assert_eq!(parse_copy_format("docx"), WalkthroughCopyFormat::Word);
        assert_eq!(parse_copy_format("markdown"), WalkthroughCopyFormat::Agent);
        assert_eq!(
            parse_copy_format("agent_task"),
            WalkthroughCopyFormat::AgentTask
        );
        assert_eq!(copy_format_label("both"), "PDF + Markdown");
        assert!(copy_confirmation_message(WalkthroughCopyFormat::AgentTask).contains("PDF"));
        assert_eq!(
            extract_image_target("![Step 1](shot-1.png \"cap\")").as_deref(),
            Some("shot-1.png")
        );
        assert_eq!(format_bytes(2048), "2.0 KB");

        let mut deep = WalkthroughDeepState::default();
        deep.open_prompt_modal(PromptModalMode::Edit, "", None);
        let pm = deep.prompt_modal.as_ref().expect("prompt modal open");
        assert_eq!(pm.selected_style_id.as_deref(), Some("walkthrough"));
        assert!(!pm.naming);
    }

    #[test]
    fn storyboard_drag_handles_variable_heights_scroll_and_stale_release() {
        let mut drag = StoryboardDrag::new(
            StoryboardDragScope {
                walkthrough_id: "wt-1".into(),
                list_kind: StoryboardListKind::Spoken,
                in_library: false,
            },
            "wt-shot-card-1".into(),
            0,
            3,
            0.0,
        );
        // Three cards with very different heights: pitches [192, 102, 252].
        drag.update_height(0, 180.0);
        drag.update_height(1, 90.0);
        drag.update_height(2, 240.0);

        // Travel below slop keeps the card seated.
        assert!(!drag.follow(2.0, 0.0));
        assert!(!drag.active);
        assert_eq!(drag.shift(0), 0.0);
        assert_eq!(drag.display_number(0), 1);

        // Travel past slop lifts the card and follows the pointer 1:1.
        assert!(drag.follow(6.0, 0.0));
        assert!(drag.active);
        assert_eq!(drag.to, 0);
        assert!((drag.shift(0) - 6.0).abs() < 1e-4);
        assert_eq!(drag.target_slot_top(), 0.0);
        assert_eq!(drag.target_slot_height(), 180.0);

        // Just before row 1's midpoint (102 / 2 = 51): row 1 stays put.
        assert!(drag.follow(50.0, 0.0));
        assert_eq!(drag.to, 0);
        assert_eq!(drag.shift(1), 0.0);

        // Crossing row 1's midpoint shifts row 1 up by dragged row 0's exact pitch (192).
        assert!(drag.follow(52.0, 0.0));
        assert_eq!(drag.to, 1);
        assert_eq!(drag.shift(1), -192.0);
        assert_eq!(drag.shift(2), 0.0);
        assert_eq!(drag.display_number(0), 2);
        assert_eq!(drag.display_number(1), 1);
        assert_eq!(drag.target_slot_top(), 102.0);

        // Auto-scrolling downward advances effective travel and crosses row 2's midpoint (102 + 126 = 228).
        assert!(drag.sync_scroll(180.0));
        assert_eq!(drag.to, 2);
        assert_eq!(drag.shift(1), -192.0);
        assert_eq!(drag.shift(2), -192.0);
        assert_eq!(drag.target_slot_top(), 354.0);

        // Dragging past bounds rubber-bands gently without escaping.
        assert!(drag.follow(700.0, 180.0));
        assert!(drag.dy > 354.0 && drag.dy < 354.0 + STORYBOARD_RUBBER_BAND_LIMIT);
        assert!(drag.follow(-400.0, 0.0));
        assert!(drag.dy < 0.0 && drag.dy > -STORYBOARD_RUBBER_BAND_LIMIT);
        assert_eq!(drag.to, 0);

        // Dragging upward from row 2 past row 1 (half = 51) and row 0 (102 + 96 = 198).
        let mut up = StoryboardDrag::new(
            StoryboardDragScope {
                walkthrough_id: "wt-1".into(),
                list_kind: StoryboardListKind::Writeup,
                in_library: true,
            },
            "wu-row-3".into(),
            2,
            3,
            0.0,
        );
        up.update_height(0, 180.0);
        up.update_height(1, 90.0);
        up.update_height(2, 240.0);
        assert!(up.follow(-60.0, 0.0));
        assert_eq!(up.to, 1);
        assert_eq!(up.shift(1), 252.0);
        assert_eq!(up.target_slot_top(), 192.0);
        assert!(up.follow(-210.0, 0.0));
        assert_eq!(up.to, 0);
        assert_eq!(up.shift(0), 252.0);
        assert_eq!(up.shift(1), 252.0);
        assert_eq!(up.target_slot_top(), 0.0);

        // Row-unmount cleanup only clears matching drags.
        let mut deep = WalkthroughDeepState {
            storyboard_drag: Some(up),
            ..Default::default()
        };
        assert!(!deep.clear_drag_for_row(false, "wu-row-3"));
        assert!(!deep.clear_drag_for_row(true, "wu-row-1"));
        assert!(deep.storyboard_drag.is_some());
        assert!(deep.clear_drag_for_row(true, "wu-row-3"));
        assert!(deep.storyboard_drag.is_none());
    }
}
