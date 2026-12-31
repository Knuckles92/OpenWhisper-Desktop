//! UI state models for full desktop parity across Walkthrough secondary windows, GPU Snap
//! Picker & Markup Canvas, Live Ink Drawing Overlay, Call Cards, Compact/Host modes, and
//! advanced Settings/Utility dialogs.

use crate::media::{CachedImage, RgbaSurface};
use ow_app::call_watch::CallCard;
use ow_app::controller::{HotkeyConflictResult, UiRemoteDiscoveredHost, WalkthroughReady};
use ow_app::runtime_discovery::UiComponentInfo;
use ow_automation::actions::walkthrough::SendOptions;
use rune::{Color, LineCap, Shape, TextEdit};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WindowMode {
    #[default]
    Normal,
    Compact,
    Host,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SnapTool {
    Arrow,
    Box,
    Ellipse,
    Pen,
    Highlight,
    Text,
    Step,
    Redact,
}

impl SnapTool {
    pub const ALL: [Self; 8] = [
        Self::Arrow,
        Self::Box,
        Self::Ellipse,
        Self::Pen,
        Self::Highlight,
        Self::Text,
        Self::Step,
        Self::Redact,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Arrow => "Arrow",
            Self::Box => "Box",
            Self::Ellipse => "Ellipse",
            Self::Pen => "Pen",
            Self::Highlight => "Highlight",
            Self::Text => "Text",
            Self::Step => "Step #",
            Self::Redact => "Redact",
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Arrow => "A",
            Self::Box => "B",
            Self::Ellipse => "O",
            Self::Pen => "P",
            Self::Highlight => "H",
            Self::Text => "T",
            Self::Step => "N",
            Self::Redact => "R",
        }
    }
}

pub const SNAP_PALETTE_RGBA: [[u8; 4]; 8] = [
    [255, 69, 58, 255],  // 1: Coral Red
    [255, 159, 10, 255], // 2: Amber
    [48, 209, 88, 255],  // 3: Green
    [10, 132, 255, 255], // 4: Blue
    [255, 214, 10, 255], // 5: Yellow
    [191, 90, 242, 255], // 6: Purple
    [255, 255, 255, 255],
    [17, 17, 19, 255],
];

#[must_use]
pub fn snap_color(idx: usize) -> Color {
    let [r, g, b, a] = SNAP_PALETTE_RGBA[idx % SNAP_PALETTE_RGBA.len()];
    Color::srgb_u8(r, g, b).alpha(f32::from(a) / 255.0)
}

#[derive(Clone, Debug)]
pub struct SnapMark {
    pub id: u64,
    pub tool: SnapTool,
    pub color_idx: usize,
    pub stroke_width: f32,
    /// Coordinates normalized in `0.0..=1.0` relative to the image/canvas dimensions so
    /// annotations scale identically between preview canvases and full-resolution PNG export.
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub points: Vec<[f32; 2]>,
    pub step_num: u32,
    pub text: String,
    pub infill: bool,
    pub redact_style: String,
}

impl SnapMark {
    /// Constrain endpoint when Shift is held (45-degree arrow, square box, circle ellipse).
    #[must_use]
    pub fn constrain(tool: SnapTool, start: [f32; 2], end: [f32; 2], shift: bool) -> [f32; 2] {
        if !shift {
            return end;
        }
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        match tool {
            SnapTool::Box | SnapTool::Ellipse => {
                let side = dx.abs().max(dy.abs());
                [
                    (start[0] + if dx >= 0.0 { side } else { -side }).clamp(0.0, 1.0),
                    (start[1] + if dy >= 0.0 { side } else { -side }).clamp(0.0, 1.0),
                ]
            }
            SnapTool::Arrow => {
                let len = dx.hypot(dy);
                if len < 1e-5 {
                    return end;
                }
                let step = std::f32::consts::FRAC_PI_4;
                let a = (dy.atan2(dx) / step).round() * step;
                [
                    (start[0] + a.cos() * len).clamp(0.0, 1.0),
                    (start[1] + a.sin() * len).clamp(0.0, 1.0),
                ]
            }
            _ => end,
        }
    }

    /// Render this vector annotation into a Rune GPU `Shape` sized `(w, h)`.
    pub fn paint_shape(&self, mut s: Shape, w: f32, h: f32) -> Shape {
        let color = snap_color(self.color_idx);
        let x0 = self.start[0] * w;
        let y0 = self.start[1] * h;
        let x1 = self.end[0] * w;
        let y1 = self.end[1] * h;
        let rx = x0.min(x1);
        let ry = y0.min(y1);
        let rw = (x1 - x0).abs().max(2.0);
        let rh = (y1 - y0).abs().max(2.0);

        match self.tool {
            SnapTool::Arrow => {
                s = s.line([x0, y0], [x1, y1], self.stroke_width, LineCap::Round, color);
                let angle = (y1 - y0).atan2(x1 - x0);
                let head = (self.stroke_width * 4.2).clamp(13.0, 24.0);
                let spread = 0.45_f32;
                let p1 = [
                    x1 - head * (angle - spread).cos(),
                    y1 - head * (angle - spread).sin(),
                ];
                let p2 = [
                    x1 - head * (angle + spread).cos(),
                    y1 - head * (angle + spread).sin(),
                ];
                s = s.fill(vec![[x1, y1], p1, p2], color);
            }
            SnapTool::Box => {
                if self.infill {
                    s = s.rounded_rect([rx, ry, rw, rh], 6.0, color.alpha(0.14));
                }
                s = s.stroke(
                    vec![
                        [rx, ry],
                        [rx + rw, ry],
                        [rx + rw, ry + rh],
                        [rx, ry + rh],
                        [rx, ry],
                    ],
                    self.stroke_width,
                    color,
                );
            }
            SnapTool::Ellipse => {
                let cx = rx + rw * 0.5;
                let cy = ry + rh * 0.5;
                let rx_rad = (rw * 0.5).max(1.0);
                let ry_rad = (rh * 0.5).max(1.0);
                let mut pts = Vec::with_capacity(41);
                for i in 0..=40 {
                    let a = (i as f32 / 40.0) * std::f32::consts::TAU;
                    pts.push([cx + rx_rad * a.cos(), cy + ry_rad * a.sin()]);
                }
                if self.infill {
                    s = s.fill(pts[..40].to_vec(), color.alpha(0.14));
                }
                s = s.stroke(pts, self.stroke_width, color);
            }
            SnapTool::Pen | SnapTool::Highlight => {
                let pts: Vec<[f32; 2]> = if self.points.len() >= 2 {
                    self.points.iter().map(|p| [p[0] * w, p[1] * h]).collect()
                } else {
                    vec![[x0, y0], [x1, y1]]
                };
                let (width, col) = if self.tool == SnapTool::Highlight {
                    (self.stroke_width * 4.5, color.alpha(0.42))
                } else {
                    (self.stroke_width, color)
                };
                s = s.stroke(pts, width, col);
            }
            SnapTool::Step => {
                s = s
                    .rounded_rect([x0 - 15.0, y0 - 15.0, 30.0, 30.0], 15.0, Color::WHITE)
                    .rounded_rect([x0 - 13.0, y0 - 13.0, 26.0, 26.0], 13.0, color);
            }
            SnapTool::Text => {
                let tw = (self.text.len().max(4) as f32 * 8.5 + 20.0).min(w - rx);
                s = s.rounded_rect([rx, ry, tw, 28.0], 6.0, color);
            }
            SnapTool::Redact => {
                let fill = match self.redact_style.as_str() {
                    "pixelate" => Color::srgb_u8(28, 32, 42).alpha(0.92),
                    "blur" => Color::srgb_u8(40, 44, 54).alpha(0.86),
                    _ => Color::srgb_u8(12, 13, 16),
                };
                s = s.rounded_rect([rx, ry, rw, rh], 4.0, fill).stroke(
                    vec![
                        [rx, ry],
                        [rx + rw, ry],
                        [rx + rw, ry + rh],
                        [rx, ry + rh],
                        [rx, ry],
                    ],
                    1.5,
                    Color::WHITE.alpha(0.28),
                );
            }
        }
        s
    }

    /// Rasterize this vector annotation permanently into an RGBA surface for PNG export.
    pub fn rasterize(&self, surf: &mut RgbaSurface) {
        let w = surf.width as f32;
        let h = surf.height as f32;
        let mut rgba = SNAP_PALETTE_RGBA[self.color_idx % SNAP_PALETTE_RGBA.len()];
        let x0 = self.start[0] * w;
        let y0 = self.start[1] * h;
        let x1 = self.end[0] * w;
        let y1 = self.end[1] * h;
        let rx = x0.min(x1) as i32;
        let ry = y0.min(y1) as i32;
        let rw = (x1 - x0).abs().max(2.0) as i32;
        let rh = (y1 - y0).abs().max(2.0) as i32;
        let scale = (w / 900.0).clamp(0.75, 2.5);
        let thick = (self.stroke_width * scale).max(2.0);

        match self.tool {
            SnapTool::Arrow => surf.draw_arrow(x0, y0, x1, y1, thick, rgba),
            SnapTool::Box => {
                if self.infill {
                    surf.fill_rect(rx, ry, rw, rh, [rgba[0], rgba[1], rgba[2], 36]);
                }
                surf.stroke_rect(rx, ry, rw, rh, thick as i32, rgba);
            }
            SnapTool::Ellipse => {
                if self.infill {
                    surf.fill_ellipse(
                        rx as f32,
                        ry as f32,
                        rw as f32,
                        rh as f32,
                        [rgba[0], rgba[1], rgba[2], 36],
                    );
                }
                surf.stroke_ellipse(rx as f32, ry as f32, rw as f32, rh as f32, thick, rgba);
            }
            SnapTool::Pen | SnapTool::Highlight => {
                let width = if self.tool == SnapTool::Highlight {
                    rgba[3] = 110;
                    thick * 4.2
                } else {
                    thick
                };
                if self.points.len() >= 2 {
                    for seg in self.points.windows(2) {
                        surf.draw_line(
                            seg[0][0] * w,
                            seg[0][1] * h,
                            seg[1][0] * w,
                            seg[1][1] * h,
                            width,
                            rgba,
                        );
                    }
                } else {
                    surf.draw_line(x0, y0, x1, y1, width, rgba);
                }
            }
            SnapTool::Step => {
                let r = 15.0 * scale;
                surf.fill_circle(x0, y0, r + 2.0, [255, 255, 255, 255]);
                surf.fill_circle(x0, y0, r, rgba);
                let label = self.step_num.max(1).to_string();
                let txt_scale = (scale * 1.8).round().clamp(1.0, 4.0) as i32;
                let (tw, th) = RgbaSurface::measure_text_scaled(&label, txt_scale);
                let fg = if self.color_idx == 6 {
                    [17, 17, 19, 255]
                } else {
                    [255, 255, 255, 255]
                };
                surf.draw_text_scaled(
                    (x0 - tw as f32 * 0.5).round() as i32,
                    (y0 - th as f32 * 0.5).round() as i32,
                    &label,
                    txt_scale,
                    fg,
                );
            }
            SnapTool::Text => {
                let label = if self.text.trim().is_empty() {
                    "Note"
                } else {
                    self.text.trim()
                };
                let txt_scale = (scale * 1.8).round().clamp(1.0, 4.0) as i32;
                let (text_w, text_h) = RgbaSurface::measure_text_scaled(label, txt_scale);
                let pad_x = (10.0 * scale).round() as i32;
                let pad_y = (7.0 * scale).round() as i32;
                let tw = (text_w + pad_x * 2).max((48.0 * scale) as i32);
                let th = (text_h + pad_y * 2).max((26.0 * scale) as i32);
                surf.fill_rounded_rect(rx, ry, tw, th, 6, rgba);
                let fg = if self.color_idx == 7 {
                    [255, 255, 255, 255]
                } else {
                    [16, 17, 20, 255]
                };
                surf.draw_text_scaled(rx + pad_x, ry + pad_y, label, txt_scale, fg);
            }
            SnapTool::Redact => {
                surf.apply_redaction(rx, ry, rw, rh, &self.redact_style);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapDestination {
    Standalone,
    WalkthroughShot {
        walkthrough_id: String,
        shot_id: Option<String>,
    },
    MeetingScreenshot {
        meeting_id: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SnapDragMode {
    #[default]
    New,
    Move,
    ResizeNW,
    ResizeN,
    ResizeNE,
    ResizeE,
    ResizeSE,
    ResizeS,
    ResizeSW,
    ResizeW,
}

/// Active fullscreen Snap Picker & GPU Screenshot Markup Canvas state.
pub struct SnapSessionState {
    pub destination: SnapDestination,
    pub original_frame: CachedImage,
    pub frame: CachedImage,
    /// Normalized selection rect `[x, y, w, h]` in `0.0..=1.0`.
    pub selection: [f32; 4],
    pub has_selection: bool,
    pub drag_mode: SnapDragMode,
    pub drag_origin_selection: [f32; 4],
    pub snapping: bool,
    pub editing_markup: bool,
    pub tool: SnapTool,
    pub color_idx: usize,
    pub stroke_width: f32,
    pub infill: bool,
    pub redact_style: String,
    pub next_id: u64,
    pub next_step: u32,
    pub marks: Vec<SnapMark>,
    pub redo: Vec<SnapMark>,
    pub draft: Option<SnapMark>,
    pub callout_input: TextEdit,
    pub status_error: Option<String>,
}

impl SnapSessionState {
    #[must_use]
    pub fn new(destination: SnapDestination, frame: CachedImage, start_in_markup: bool) -> Self {
        Self {
            destination,
            original_frame: frame.clone(),
            frame,
            selection: [0.12, 0.12, 0.76, 0.74],
            has_selection: start_in_markup,
            drag_mode: SnapDragMode::New,
            drag_origin_selection: [0.12, 0.12, 0.76, 0.74],
            snapping: true,
            editing_markup: start_in_markup,
            tool: SnapTool::Arrow,
            color_idx: 0,
            stroke_width: 3.5,
            infill: false,
            redact_style: "blackout".into(),
            next_id: 1,
            next_step: 1,
            marks: Vec::new(),
            redo: Vec::new(),
            draft: None,
            callout_input: TextEdit::new("Click here"),
            status_error: None,
        }
    }

    #[must_use]
    pub fn markup_summary(&self) -> String {
        if self.marks.is_empty() {
            return String::new();
        }
        let mut counts = std::collections::BTreeMap::<&'static str, usize>::new();
        for m in &self.marks {
            *counts.entry(m.tool.label()).or_insert(0) += 1;
        }
        counts
            .into_iter()
            .map(|(k, n)| {
                if n == 1 {
                    k.to_string()
                } else {
                    format!("{n} {k}s")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Crop the frozen frame to the active selection and rasterize all vector annotations.
    #[must_use]
    pub fn export_composited(&self) -> CachedImage {
        let mut surf = RgbaSurface::from_cached(&self.frame);
        if !self.editing_markup && self.has_selection {
            let x = (self.selection[0] * surf.width as f32).round() as u32;
            let y = (self.selection[1] * surf.height as f32).round() as u32;
            let w = (self.selection[2] * surf.width as f32).round().max(8.0) as u32;
            let h = (self.selection[3] * surf.height as f32).round().max(8.0) as u32;
            surf = surf.crop(x, y, w, h);
        }
        for mark in &self.marks {
            mark.rasterize(&mut surf);
        }
        surf.into_cached()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InkToolMode {
    Draw(SnapTool),
    Region,
    Window,
}

/// Active fullscreen transparent Live Ink Drawing overlay state (used during Walkthroughs).
pub struct InkSessionState {
    pub walkthrough_id: String,
    pub auto_mode: bool,
    pub tool: Option<InkToolMode>,
    pub color_idx: usize,
    pub infill: bool,
    pub snap_edges: bool,
    pub keep_marks: bool,
    pub delay_secs: u8,
    pub countdown_secs: f32,
    pub redact_style: String,
    pub next_id: u64,
    pub next_step: u32,
    pub marks: Vec<SnapMark>,
    pub redo: Vec<SnapMark>,
    pub draft: Option<SnapMark>,
    pub region_rect: Option<[f32; 4]>,
    pub callout_input: TextEdit,
}

impl InkSessionState {
    #[must_use]
    pub fn new(walkthrough_id: String, auto_mode: bool, delay_secs: u8) -> Self {
        Self {
            walkthrough_id,
            auto_mode,
            tool: Some(InkToolMode::Draw(SnapTool::Arrow)),
            color_idx: 0,
            infill: false,
            snap_edges: true,
            keep_marks: false,
            delay_secs,
            countdown_secs: 0.0,
            redact_style: "blackout".into(),
            next_id: 1,
            next_step: 1,
            marks: Vec::new(),
            redo: Vec::new(),
            draft: None,
            region_rect: None,
            callout_input: TextEdit::new("Note"),
        }
    }
}

/// Live Walkthrough Capture settings & floating column visual state.
pub struct WalkthroughUiState {
    pub auto_mode: bool,
    pub capture_delay_secs: u8,
    pub snap_mode: String, // "region" | "window" | "screen"
    pub minimize_to_tray: bool,
    pub follow_notes: bool,
    pub writer_agent: String, // "claude_code" | "codex" | "opencode_cli"
    pub writeup_style: String,
    pub writeup_prompt: TextEdit,
    pub prompt_editor_open: bool,
    pub review_mode: bool,
    pub cancel_confirming: bool,
    pub note_held: bool,
    pub voice_ticks: Vec<f32>,
    pub voice_tick_accum: f32,
    pub elapsed_secs: f32,
    pub send_menu_open: bool,
    pub send_options: Option<SendOptions>,
    pub send_folder_input: TextEdit,
    pub writing_label: Option<String>,
}

impl Default for WalkthroughUiState {
    fn default() -> Self {
        Self {
            auto_mode: false,
            capture_delay_secs: 0,
            snap_mode: "region".into(),
            minimize_to_tray: false,
            follow_notes: true,
            writer_agent: "claude_code".into(),
            writeup_style: "Walkthrough".into(),
            writeup_prompt: TextEdit::new(""),
            prompt_editor_open: false,
            review_mode: false,
            cancel_confirming: false,
            note_held: false,
            voice_ticks: vec![
                4.0, 7.0, 11.0, 9.0, 14.0, 12.0, 6.0, 10.0, 15.0, 8.0, 5.0, 12.0,
            ],
            voice_tick_accum: 0.0,
            elapsed_secs: 0.0,
            send_menu_open: false,
            send_options: None,
            send_folder_input: TextEdit::new(""),
            writing_label: None,
        }
    }
}

/// Non-activating bottom-right Walkthrough Ready result card state.
pub struct WalkthroughReadyUiState {
    pub card: WalkthroughReady,
    pub copy_format: String,
    pub hovered: bool,
    pub visited: bool,
    pub more_open: bool,
    pub send_open: bool,
    pub remaining_secs: f32,
    pub notice: Option<(String, bool)>,
    pub pdf_path: Option<std::path::PathBuf>,
    pub docx_path: Option<std::path::PathBuf>,
    pub md_path: Option<std::path::PathBuf>,
}

impl WalkthroughReadyUiState {
    #[must_use]
    pub fn from_card(card: WalkthroughReady) -> Self {
        let fmt = if card.export_format.is_empty() {
            "pdf".into()
        } else {
            card.export_format.clone()
        };
        Self {
            card,
            copy_format: fmt,
            hovered: false,
            visited: false,
            more_open: false,
            send_open: false,
            remaining_secs: 14.0,
            notice: None,
            pdf_path: None,
            docx_path: None,
            md_path: None,
        }
    }
}

/// Non-activating floating Call Detection Card state.
#[derive(Clone, Debug)]
pub struct CallCardUiState {
    pub card: CallCard,
    pub seconds_left: f32,
}

impl CallCardUiState {
    #[must_use]
    pub fn new(card: CallCard) -> Self {
        let secs = match &card {
            CallCard::Offer { seconds, .. } => *seconds as f32,
            CallCard::Ending { seconds, .. } => *seconds as f32,
            CallCard::CheckIn { .. } => 30.0,
            CallCard::Started { .. } => 12.0,
        };
        Self {
            card,
            seconds_left: secs,
        }
    }
}

/// Cleanup Profile Create/Edit modal state.
pub struct ProfileEditorState {
    pub editing_id: Option<String>,
    pub name: TextEdit,
    pub instructions: TextEdit,
    pub hotkey: TextEdit,
    pub targets: Vec<String>,
    pub color: String,
    pub icon: String,
    pub use_learned_rules: bool,
}

impl Default for ProfileEditorState {
    fn default() -> Self {
        Self {
            editing_id: None,
            name: TextEdit::new(""),
            instructions: TextEdit::new(""),
            hotkey: TextEdit::new(""),
            targets: Vec::new(),
            color: "blue".into(),
            icon: "wand".into(),
            use_learned_rules: true,
        }
    }
}

/// Automation Action Create/Edit/Test state.
pub struct ActionEditorState {
    pub editing_id: Option<String>,
    pub name: TextEdit,
    pub kind: String, // "webhook" | "program" | "prompt"
    pub hotkey: TextEdit,
    pub target: TextEdit,
    pub prompt: TextEdit,
    pub enabled: bool,
    pub last_test_result: Option<String>,
}

impl Default for ActionEditorState {
    fn default() -> Self {
        Self {
            editing_id: None,
            name: TextEdit::new(""),
            kind: "webhook".into(),
            hotkey: TextEdit::new(""),
            target: TextEdit::new(""),
            prompt: TextEdit::new(""),
            enabled: true,
            last_test_result: None,
        }
    }
}

/// Interactive hotkey capture widget state.
#[derive(Clone, Debug)]
pub struct HotkeyCaptureState {
    pub field_key: String,
    pub field_label: String,
    pub candidate: String,
    pub conflict: Option<HotkeyConflictResult>,
}

/// Local Log Review & Redaction modal state (mirrors `LogShare.tsx` / `log_review.rs`).
#[derive(Clone, Debug)]
pub struct LogReviewUiState {
    pub review_id: u64,
    pub include_crash: bool,
    pub hide_secret: bool,
    pub hide_user: bool,
    pub hide_file: bool,
    pub hide_computer: bool,
    pub hide_device: bool,
    pub hide_address: bool,
    pub hide_custom: bool,
    pub marked_only: bool,
    pub custom_words: TextEdit,
    pub counts: std::collections::BTreeMap<ow_platform::logs::Kind, usize>,
    pub preview_text: String,
    pub line_count: usize,
    pub redacted_count: usize,
    pub saved_filename: Option<String>,
}

impl LogReviewUiState {
    #[must_use]
    pub fn hidden_kinds(&self) -> Vec<ow_platform::logs::Kind> {
        use ow_platform::logs::Kind;
        let mut out = Vec::new();
        if self.hide_secret {
            out.push(Kind::Secret);
        }
        if self.hide_user {
            out.push(Kind::User);
        }
        if self.hide_file {
            out.push(Kind::File);
        }
        if self.hide_computer {
            out.push(Kind::Computer);
        }
        if self.hide_device {
            out.push(Kind::Device);
        }
        if self.hide_address {
            out.push(Kind::Address);
        }
        if self.hide_custom {
            out.push(Kind::Custom);
        }
        out
    }

    #[must_use]
    pub fn parsed_custom_words(&self) -> Vec<String> {
        self.custom_words
            .text
            .split([',', '\n'])
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty())
            .collect()
    }
}

/// History Calendar monthly filter modal state.
#[derive(Clone, Copy, Debug, Default)]
pub struct HistoryCalendarState {
    pub year: i32,
    pub month: u32,
    pub selected_day: Option<(i32, u32, u32)>,
    /// Dictations, Files and Meetings, in that order.
    pub hidden_kinds: [bool; 3],
    pub picking_month: bool,
}

/// History Export modal state.
#[derive(Clone, Debug)]
pub struct HistoryExportState {
    pub format: String,       // "md" | "json" | "csv" | "txt" | "srt" | "vtt"
    pub include_text: String, // "cleaned" | "raw" | "both"
    pub starred_only: bool,
    pub audio_only: bool,
    pub separate_files: bool,
    pub selected_ids: Option<std::collections::HashSet<String>>,
    pub selection_search: TextEdit,
    pub selection_page: usize,
    /// Whether the two dates below count.
    pub date_range: bool,
    pub from_date: TextEdit,
    pub to_date: TextEdit,
    pub last_preview: Option<String>,
}

impl Default for HistoryExportState {
    fn default() -> Self {
        Self {
            format: "md".into(),
            include_text: "cleaned".into(),
            starred_only: false,
            audio_only: false,
            separate_files: false,
            selected_ids: None,
            selection_search: TextEdit::new(""),
            selection_page: 0,
            date_range: false,
            from_date: TextEdit::new(""),
            to_date: TextEdit::new(""),
            last_preview: None,
        }
    }
}

/// App Update modal state.
#[derive(Clone, Debug, Default)]
pub struct AppUpdateModalState {
    pub open: bool,
    pub rollback_error: Option<String>,
    pub downloading: bool,
    pub progress_pct: u8,
    pub status_message: Option<String>,
    pub transaction_id: Option<String>,
    pub release_url: Option<String>,
}

/// Meeting Setup modal & Meeting Notes editing state.
pub struct MeetingExtraState {
    pub setup_open: bool,
    pub recovery_ids: Vec<String>,
    pub notes_editing: bool,
    pub notes_draft: TextEdit,
    pub speaker_rename_key: Option<String>,
    pub speaker_rename_input: TextEdit,
    pub screenshots: Vec<(String, String)>, // (id, caption)
}

impl Default for MeetingExtraState {
    fn default() -> Self {
        Self {
            setup_open: false,
            recovery_ids: Vec::new(),
            notes_editing: false,
            notes_draft: TextEdit::new(""),
            speaker_rename_key: None,
            speaker_rename_input: TextEdit::new(""),
            screenshots: Vec::new(),
        }
    }
}

/// Remote Pairing modal & Host Mode dashboard state.
#[derive(Default)]
pub struct RemoteExtraState {
    pub pair_modal_open: bool,
    pub scanning_hosts: bool,
    pub nearby_hosts: Vec<UiRemoteDiscoveredHost>,
    pub components: Vec<UiComponentInfo>,
    pub gpu_crash_offer_message: Option<String>,
}

/// Live component / model download progress row updated by `"download:progress"` events.
#[derive(Clone, Debug, Default)]
pub struct DownloadProgressRow {
    pub id: String,
    pub status: String,
    pub percent: u8,
    pub message: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SetupWizardStep {
    #[default]
    Welcome,
    Record,
    Cleanup,
    Output,
    Ready,
}

impl SetupWizardStep {
    pub const ALL: [Self; 5] = [
        Self::Welcome,
        Self::Record,
        Self::Cleanup,
        Self::Output,
        Self::Ready,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Record => 1,
            Self::Cleanup => 2,
            Self::Output => 3,
            Self::Ready => 4,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Welcome => "Welcome",
            Self::Record => "Record",
            Self::Cleanup => "Cleanup",
            Self::Output => "Output",
            Self::Ready => "Ready",
        }
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Record),
            Self::Record => Some(Self::Cleanup),
            Self::Cleanup => Some(Self::Output),
            Self::Output => Some(Self::Ready),
            Self::Ready => None,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Record => Some(Self::Welcome),
            Self::Cleanup => Some(Self::Record),
            Self::Output => Some(Self::Cleanup),
            Self::Ready => Some(Self::Output),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SetupWizardRole {
    #[default]
    Local,
    Client,
    Host,
}

/// Full 5-step Guided Setup Wizard state (mirrors `ui/src/pages/SetupWizard.tsx`).
pub struct SetupWizardState {
    pub step: SetupWizardStep,
    pub role: SetupWizardRole,
    pub try_text: TextEdit,
    pub record_check_active: bool,
    pub record_check_result: Option<String>,
    pub import_open: bool,
    pub import_path: TextEdit,
    pub import_preview_entries: Option<u64>,
    pub import_suggested_folders: Option<ow_db::import::ImportFolders>,
    pub import_busy: bool,
    pub import_status: Option<String>,
    pub adopt_busy: bool,
    pub adopt_status: Option<String>,
}

impl Default for SetupWizardState {
    fn default() -> Self {
        Self {
            step: SetupWizardStep::Welcome,
            role: SetupWizardRole::Local,
            try_text: TextEdit::new(""),
            record_check_active: false,
            record_check_result: None,
            import_open: false,
            import_path: TextEdit::new(""),
            import_preview_entries: None,
            import_suggested_folders: None,
            import_busy: false,
            import_status: None,
            adopt_busy: false,
            adopt_status: None,
        }
    }
}

/// Quick Record extended state (active recording profile, restyle preview, voice routing,
/// upload batch options, result view toggles, and live component download progress).
pub struct QuickRecordExtra {
    pub recording_profile: Option<ow_app::controller::UiRecordingProfile>,
    pub restyled_preview: Option<(String, String, String)>, // (entry_id, profile_name, text)
    pub restyle_busy: bool,
    pub voice_routing: Option<ow_automation::actions::routing::RoutingStatus>,
    pub downloads: std::collections::BTreeMap<String, DownloadProgressRow>,
    pub upload_profile_id: String,
    pub upload_relation: ow_engine::batch::BatchRelation,
    pub upload_custom_instructions: TextEdit,
    pub upload_custom_combine: bool,
    pub upload_decode_on_host: bool,
    pub staged_uploads: Vec<ow_app::controller::UiUploadFileInput>,
    pub result_show_raw: bool,
    pub result_stats_expanded: bool,
}

impl Default for QuickRecordExtra {
    fn default() -> Self {
        Self {
            recording_profile: None,
            restyled_preview: None,
            restyle_busy: false,
            voice_routing: None,
            downloads: std::collections::BTreeMap::new(),
            upload_profile_id: String::new(),
            upload_relation: ow_engine::batch::BatchRelation::Separate,
            upload_custom_instructions: TextEdit::new(""),
            upload_custom_combine: false,
            upload_decode_on_host: false,
            staged_uploads: Vec::new(),
            result_show_raw: false,
            result_stats_expanded: false,
        }
    }
}
