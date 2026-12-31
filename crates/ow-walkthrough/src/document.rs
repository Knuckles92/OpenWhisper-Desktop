//! Native pure-Rust PDF 1.4 generator for walkthroughs and Markdown write-ups.
//!
//! Produces valid, paginated PDF documents with:
//! - Standard Letter (612 × 792 pt) or A4 (595.28 × 841.89 pt) page geometry
//! - Embedded lossless PNG screenshots (FlateDecode RGB XObjects composited onto white)
//! - Hairline `#DCD5CB` screenshot frames, coral step badges, titles, metadata, and captions
//! - Accurate byte-offset `xref` tables, `Info` metadata (`Creator: OpenWhisper`), and `%%EOF`

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use ow_core::WalkthroughPageSize;

use crate::error::{Result, WalkthroughError};
use crate::markdown::{
    MarkdownBlock, format_label, format_when, header_lines, paragraphs, parse_markdown_blocks,
    part_shot_count, strip_inline_markdown, walkthrough_parts,
};
use crate::snap::{Color, RgbaImage};
use crate::storage::{DocumentFormat, Look, PDF_NAME, TITLE, Walkthrough};

mod unicode;

// Layout constants matching OpenWhisper `services/walkthrough/document.py`
const MARGIN_X_PT: f64 = 0.75 * 72.0; // 54 pt
const MARGIN_Y_PT: f64 = 0.70 * 72.0; // 50.4 pt
const MAX_IMAGE_HEIGHT_RATIO: f64 = 0.62;
const FRAME_WIDTH_PT: f64 = 0.6;
const FRAME_RGB: (f64, f64, f64) = (
    0xDC as f64 / 255.0,
    0xD5 as f64 / 255.0,
    0xCB as f64 / 255.0,
);
const TITLE_SIZE_PT: f64 = 22.0;
const META_SIZE_PT: f64 = 9.5;
const BODY_SIZE_PT: f64 = 11.0;
const BODY_LEADING_PT: f64 = 16.0; // ~145%
const CAPTION_SIZE_PT: f64 = 8.5;
const CODE_SIZE_PT: f64 = 9.5;
const BADGE_RADIUS_PT: f64 = 8.5;

const TEXT_RGB: (f64, f64, f64) = (0.12, 0.11, 0.10);
const META_RGB: (f64, f64, f64) = (
    0x6B as f64 / 255.0,
    0x64 as f64 / 255.0,
    0x5C as f64 / 255.0,
);
const CAPTION_RGB: (f64, f64, f64) = (
    0x8A as f64 / 255.0,
    0x82 as f64 / 255.0,
    0x78 as f64 / 255.0,
);
const BADGE_RGB: (f64, f64, f64) = (
    0xFF as f64 / 255.0,
    0x4F as f64 / 255.0,
    0x3A as f64 / 255.0,
);
const CODE_BG_RGB: (f64, f64, f64) = (
    0xF4 as f64 / 255.0,
    0xF1 as f64 / 255.0,
    0xEC as f64 / 255.0,
);

/// Summary report emitted alongside generated PDF bytes (useful for diagnostics & tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfLayoutReport {
    pub page_count: usize,
    pub embedded_images: usize,
    pub title: String,
    pub page_width_pt: u32,
    pub page_height_pt: u32,
}

/// Page dimensions in PDF points (`1 pt = 1/72 in`).
#[must_use]
pub fn page_dimensions_pt(page_size: WalkthroughPageSize) -> (f64, f64) {
    match page_size {
        WalkthroughPageSize::A4 => (595.28, 841.89),
        WalkthroughPageSize::Auto | WalkthroughPageSize::Letter => (612.0, 792.0),
    }
}

/// Write `folder/walkthrough.pdf` and return its path.
pub fn write_pdf(
    walkthrough: &Walkthrough,
    folder: &Path,
    page_size: WalkthroughPageSize,
    format: &DocumentFormat,
) -> Result<PathBuf> {
    let (bytes, _report) = render_pdf_bytes(walkthrough, page_size, format)?;
    let path = folder.join(PDF_NAME);
    write_pdf_file(&path, &bytes)?;
    Ok(path.to_path_buf())
}

/// Write an arbitrary Markdown write-up as a PDF to `path` and return `path`.
pub fn write_markdown_pdf(
    markdown: &str,
    path: &Path,
    folder: &Path,
    title: &str,
    page_size: WalkthroughPageSize,
    look: &Look,
) -> Result<PathBuf> {
    let (bytes, _report) = render_markdown_pdf_bytes(markdown, folder, title, page_size, look)?;
    write_pdf_file(path, &bytes)?;
    Ok(path.to_path_buf())
}

fn write_pdf_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(())
}

/// Render a [`Walkthrough`] into PDF 1.4 bytes and return `(bytes, PdfLayoutReport)`.
pub fn render_pdf_bytes(
    walkthrough: &Walkthrough,
    page_size: WalkthroughPageSize,
    format: &DocumentFormat,
) -> Result<(Vec<u8>, PdfLayoutReport)> {
    let (page_w, page_h) = page_dimensions_pt(page_size);
    let effective_title = walkthrough
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(format.title.as_str());
    let doc_title = format!(
        "{} · {}",
        if effective_title.trim().is_empty() {
            TITLE
        } else {
            effective_title.trim()
        },
        format_when(walkthrough.started_at)
    );

    let mut builder = PdfBuilder::new(page_w, page_h, doc_title, TEXT_RGB, TEXT_RGB);
    let parts = walkthrough_parts(walkthrough);
    let shots = part_shot_count(&parts);

    // Document title
    if !effective_title.trim().is_empty() {
        builder.draw_wrapped_text(
            effective_title.trim(),
            PdfFont::Bold,
            TITLE_SIZE_PT,
            TITLE_SIZE_PT * 1.25,
            TEXT_RGB,
            0.0,
        )?;
        builder.advance(4.0);
    }

    // Details & about header lines
    for line in header_lines(walkthrough, shots, format) {
        builder.draw_wrapped_text(
            &line,
            PdfFont::Regular,
            META_SIZE_PT,
            META_SIZE_PT * 1.4,
            META_RGB,
            0.0,
        )?;
    }
    if !effective_title.trim().is_empty() || format.details || format.about {
        builder.advance(12.0);
    }

    // Sections
    for part in &parts {
        // Estimate section height to keep small text + screenshot together on one page if possible.
        let loaded_image = part
            .shot
            .as_deref()
            .and_then(|p| RgbaImage::load_png(p).ok());

        let img_display_size = loaded_image
            .as_ref()
            .map(|img| builder.fit_image_size(img.width, img.height));
        // Use the same shaped rows for pagination and painting. Repeating
        // font fallback for each paragraph is expensive for long guides.
        let mut body = Vec::new();
        let mut text_height = 0.0;
        for para in paragraphs(&part.words) {
            let lines = builder.lines(
                &para,
                builder.content_width(),
                BODY_SIZE_PT,
                PdfFont::Regular,
            )?;
            text_height += lines.len() as f64 * BODY_LEADING_PT + 6.0;
            body.push(lines);
        }
        let badge_height = if part.number > 0 { 22.0 } else { 0.0 };
        let caption_height = if format.captions && part.number > 0 {
            16.0
        } else {
            0.0
        };
        let total_needed = badge_height
            + text_height
            + img_display_size.map_or(0.0, |(_, h)| h + 10.0)
            + caption_height;

        if builder.used_height() > 0.0
            && total_needed <= builder.content_height()
            && total_needed > builder.remaining_height()
        {
            builder.new_page();
        }

        // Step badge row when screenshot is present
        if part.number > 0 {
            let step_heading = if let Some(ref custom) = part.caption {
                if !custom.trim().is_empty() {
                    format!("Step {} — {}", part.number, custom.trim())
                } else {
                    format!("Step {}", part.number)
                }
            } else {
                format!("Step {}", part.number)
            };
            builder.draw_step_badge_row(part.number, &step_heading)?;
        }

        // Spoken paragraphs
        for lines in body {
            builder.draw_lines(
                lines,
                PdfFont::Regular,
                BODY_SIZE_PT,
                BODY_LEADING_PT,
                TEXT_RGB,
                0.0,
            );
            builder.advance(6.0);
        }

        // Screenshot image + caption
        if let Some(img) = loaded_image {
            let (draw_w, draw_h) = builder.fit_image_size(img.width, img.height);
            let needed = draw_h + if format.captions { 18.0 } else { 8.0 };
            if builder.used_height() > 0.0 && needed > builder.remaining_height() {
                builder.new_page();
            }
            let img_name = builder.add_image(&img)?;
            builder.draw_image(&img_name, draw_w, draw_h);
            if format.captions {
                let caption = format_label(part, " · ", "");
                builder.advance(4.0);
                builder.draw_wrapped_text(
                    &caption,
                    PdfFont::Regular,
                    CAPTION_SIZE_PT,
                    CAPTION_SIZE_PT * 1.35,
                    CAPTION_RGB,
                    0.0,
                )?;
            }
            builder.advance(12.0);
        }
    }

    builder.finish()
}

/// Render arbitrary Markdown (e.g. an AI write-up) into PDF 1.4 bytes.
pub fn render_markdown_pdf_bytes(
    markdown: &str,
    folder: &Path,
    title: &str,
    page_size: WalkthroughPageSize,
    look: &Look,
) -> Result<(Vec<u8>, PdfLayoutReport)> {
    let (page_w, page_h) = page_dimensions_pt(page_size);
    let text_rgb = parse_css_color(&look.text_color).unwrap_or(TEXT_RGB);
    let heading_rgb = parse_css_color(&look.heading_color).unwrap_or(text_rgb);
    let mut builder = PdfBuilder::new(
        page_w,
        page_h,
        if title.trim().is_empty() {
            TITLE.to_owned()
        } else {
            title.trim().to_owned()
        },
        text_rgb,
        heading_rgb,
    );

    builder.subset.family = look.font.trim().to_owned();
    let blocks = parse_markdown_blocks(markdown);
    for block in blocks {
        match block {
            MarkdownBlock::Heading { level, text } => {
                let size = match level {
                    1 => 20.0,
                    2 => 15.0,
                    3 => 13.0,
                    _ => 11.5,
                };
                if builder.used_height() > 0.0 {
                    builder.advance(6.0);
                }
                if builder.remaining_height() < size * 2.5 {
                    builder.new_page();
                }
                let clean = strip_inline_markdown(&text);
                builder.draw_wrapped_text(
                    &clean,
                    PdfFont::Bold,
                    size,
                    size * 1.3,
                    builder.heading_rgb,
                    0.0,
                )?;
                builder.advance(4.0);
            }
            MarkdownBlock::Paragraph(text) => {
                let clean = strip_inline_markdown(&text);
                builder.draw_wrapped_text(
                    &clean,
                    PdfFont::Regular,
                    BODY_SIZE_PT,
                    BODY_LEADING_PT,
                    builder.text_rgb,
                    0.0,
                )?;
                builder.advance(6.0);
            }
            MarkdownBlock::BulletItem { indent, text } => {
                let clean = format!("• {}", strip_inline_markdown(&text));
                let left_indent = 12.0 + (indent as f64) * 14.0;
                builder.draw_wrapped_text(
                    &clean,
                    PdfFont::Regular,
                    BODY_SIZE_PT,
                    BODY_LEADING_PT,
                    builder.text_rgb,
                    left_indent,
                )?;
                builder.advance(3.0);
            }
            MarkdownBlock::OrderedItem {
                indent,
                number,
                text,
            } => {
                let clean = format!("{number}. {}", strip_inline_markdown(&text));
                let left_indent = 12.0 + (indent as f64) * 14.0;
                builder.draw_wrapped_text(
                    &clean,
                    PdfFont::Regular,
                    BODY_SIZE_PT,
                    BODY_LEADING_PT,
                    builder.text_rgb,
                    left_indent,
                )?;
                builder.advance(3.0);
            }
            MarkdownBlock::CodeBlock { code, .. } => {
                builder.draw_code_block(&code)?;
                builder.advance(6.0);
            }
            MarkdownBlock::BlockQuote(text) => {
                let clean = strip_inline_markdown(&text);
                builder.draw_blockquote(&clean)?;
                builder.advance(6.0);
            }
            MarkdownBlock::HorizontalRule => {
                builder.draw_horizontal_rule();
                builder.advance(8.0);
            }
            MarkdownBlock::Image { alt, target } => {
                let path = resolve_markdown_image_path(folder, &target);
                if let Some(p) = path
                    && let Ok(img) = RgbaImage::load_png(&p)
                {
                    let (draw_w, draw_h) = builder.fit_image_size(img.width, img.height);
                    let needed = draw_h + if alt.trim().is_empty() { 8.0 } else { 18.0 };
                    if builder.used_height() > 0.0 && needed > builder.remaining_height() {
                        builder.new_page();
                    }
                    let img_name = builder.add_image(&img)?;
                    builder.draw_image(&img_name, draw_w, draw_h);
                    if !alt.trim().is_empty() {
                        builder.advance(4.0);
                        builder.draw_wrapped_text(
                            alt.trim(),
                            PdfFont::Regular,
                            CAPTION_SIZE_PT,
                            CAPTION_SIZE_PT * 1.35,
                            CAPTION_RGB,
                            0.0,
                        )?;
                    }
                    builder.advance(10.0);
                }
            }
        }
    }

    builder.finish()
}

fn resolve_markdown_image_path(folder: &Path, target: &str) -> Option<PathBuf> {
    let candidate = Path::new(target);
    let path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        folder.join(candidate)
    };
    if path.is_file() { Some(path) } else { None }
}

pub(crate) fn parse_css_color(spec: &str) -> Option<(f64, f64, f64)> {
    let s = spec.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(c) = Color::from_hex(&s) {
        return Some((
            f64::from(c.r) / 255.0,
            f64::from(c.g) / 255.0,
            f64::from(c.b) / 255.0,
        ));
    }
    let named = match s.as_str() {
        "black" => (0x00, 0x00, 0x00),
        "white" => (0xFF, 0xFF, 0xFF),
        "red" => (0xFF, 0x00, 0x00),
        "green" => (0x00, 0x80, 0x00),
        "blue" => (0x00, 0x00, 0xFF),
        "purple" => (0x80, 0x00, 0x80),
        "navy" => (0x00, 0x00, 0x80),
        "teal" => (0x00, 0x80, 0x80),
        "maroon" => (0x80, 0x00, 0x00),
        "orange" => (0xFF, 0xA5, 0x00),
        "gray" | "grey" => (0x80, 0x80, 0x80),
        "indigo" => (0x4B, 0x00, 0x82),
        "crimson" => (0xDC, 0x14, 0x3C),
        "coral" => (0xFF, 0x4F, 0x3A),
        "amber" => (0xF5, 0xA5, 0x24),
        _ => return None,
    };
    Some((
        f64::from(named.0) / 255.0,
        f64::from(named.1) / 255.0,
        f64::from(named.2) / 255.0,
    ))
}

// ---------------------------------------------------------------------------
// Internal PDF 1.4 Writer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum PdfFont {
    Regular, // F1 = Helvetica
    Bold,    // F2 = Helvetica-Bold
    Mono,    // F3 = Courier
}

impl PdfFont {
    const fn resource_name(self) -> &'static str {
        match self {
            Self::Regular => "F1",
            Self::Bold => "F2",
            Self::Mono => "F3",
        }
    }

    /// Average character width multiplier in ems for word wrapping.
    const fn avg_width_em(self) -> f64 {
        match self {
            Self::Regular => 0.50,
            Self::Bold => 0.54,
            Self::Mono => 0.60,
        }
    }
}

struct PdfImageObject {
    name: String,
    width: u32,
    height: u32,
    compressed_rgb: Vec<u8>,
}

enum Line {
    Standard(String),
    Shaped(unicode::Row),
}

fn needs_shaping(text: &str) -> bool {
    text.chars()
        .any(|ch| !ch.is_whitespace() && unicode_to_winansi_byte(ch).is_none())
}

struct PdfBuilder {
    page_w: f64,
    page_h: f64,
    title: String,
    text_rgb: (f64, f64, f64),
    heading_rgb: (f64, f64, f64),
    pages: Vec<String>,
    images: Vec<PdfImageObject>,
    subset: unicode::Subset,
    cursor_y: f64, // distance from top margin (0 .. content_height)
}

impl PdfBuilder {
    fn new(
        page_w: f64,
        page_h: f64,
        title: String,
        text_rgb: (f64, f64, f64),
        heading_rgb: (f64, f64, f64),
    ) -> Self {
        Self {
            page_w,
            page_h,
            title,
            text_rgb,
            heading_rgb,
            pages: vec![String::new()],
            images: Vec::new(),
            subset: unicode::Subset::default(),
            cursor_y: 0.0,
        }
    }

    fn content_width(&self) -> f64 {
        self.page_w - 2.0 * MARGIN_X_PT
    }

    fn content_height(&self) -> f64 {
        self.page_h - 2.0 * MARGIN_Y_PT
    }

    fn used_height(&self) -> f64 {
        self.cursor_y
    }

    fn remaining_height(&self) -> f64 {
        (self.content_height() - self.cursor_y).max(0.0)
    }

    fn advance(&mut self, dy: f64) {
        self.cursor_y += dy;
    }

    fn new_page(&mut self) {
        self.pages.push(String::new());
        self.cursor_y = 0.0;
    }

    fn current_stream(&mut self) -> &mut String {
        self.pages.last_mut().expect("at least one PDF page")
    }

    /// Convert top-down content `y` into PDF bottom-up page coordinate.
    fn pdf_y(&self, top_y: f64) -> f64 {
        self.page_h - MARGIN_Y_PT - top_y
    }

    fn fit_image_size(&self, img_w: u32, img_h: u32) -> (f64, f64) {
        let max_w = self.content_width();
        let max_h = self.content_height() * MAX_IMAGE_HEIGHT_RATIO;
        let w = f64::from(img_w.max(1));
        let h = f64::from(img_h.max(1));
        let scale = (max_w / w).min(max_h / h).min(1.0);
        // If image is small (e.g. tiny synthetic test PNG), keep proportional size up to max_w
        // while preserving crispness.
        let final_scale = if w < 120.0 && h < 120.0 {
            scale
        } else {
            (max_w / w).min(max_h / h)
        };
        (w * final_scale, h * final_scale)
    }

    fn lines(&mut self, text: &str, width: f64, size: f64, font: PdfFont) -> Result<Vec<Line>> {
        let mut lines = Vec::new();
        for raw in text.split('\n') {
            if needs_shaping(raw) {
                lines.extend(
                    self.subset
                        .layout(raw, width, size, font)?
                        .into_iter()
                        .map(Line::Shaped),
                );
            } else {
                lines.extend(
                    wrap_text(raw, width, size, font)
                        .into_iter()
                        .map(Line::Standard),
                );
            }
        }
        Ok(lines)
    }

    fn draw_step_badge_row(&mut self, step: usize, label: &str) -> Result<()> {
        let row_h = 22.0;
        if self.used_height() > 0.0 && row_h > self.remaining_height() {
            self.new_page();
        }
        let cx = MARGIN_X_PT + BADGE_RADIUS_PT;
        let cy = self.pdf_y(self.cursor_y + BADGE_RADIUS_PT + 2.0);
        let r = BADGE_RADIUS_PT;
        let k = r * 0.552_284_75;
        let step_str = step.to_string();
        let text_x = MARGIN_X_PT + 2.0 * BADGE_RADIUS_PT + 8.0;
        let text_y = cy - 3.5;
        let badge_num_x = cx - (step_str.len() as f64 * 2.7);
        let badge_num_y = cy - 3.0;
        let safe_num = encode_pdf_text_winansi(&step_str);

        let stream = self.current_stream();
        // Filled coral circle via 4 cubic Beziers.
        let _ = writeln!(
            stream,
            "q {:.3} {:.3} {:.3} rg \
{:.2} {:.2} m \
{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c f Q",
            BADGE_RGB.0,
            BADGE_RGB.1,
            BADGE_RGB.2,
            cx + r,
            cy,
            cx + r,
            cy + k,
            cx + k,
            cy + r,
            cx,
            cy + r,
            cx - k,
            cy + r,
            cx - r,
            cy + k,
            cx - r,
            cy,
            cx - r,
            cy - k,
            cx - k,
            cy - r,
            cx,
            cy - r,
            cx + k,
            cy - r,
            cx + r,
            cy - k,
            cx + r,
            cy,
        );
        // Step number inside badge
        let _ = writeln!(
            stream,
            "BT /F2 9.0 Tf 1 1 1 rg {:.2} {:.2} Td ({safe_num}) Tj ET",
            badge_num_x, badge_num_y
        );
        // Step heading label beside badge
        if needs_shaping(label) {
            self.advance(3.0);
            self.draw_wrapped_text(
                label,
                PdfFont::Bold,
                BODY_SIZE_PT,
                BODY_LEADING_PT,
                TEXT_RGB,
                text_x - MARGIN_X_PT,
            )?;
            self.advance(3.0);
            return Ok(());
        }
        let safe_label = encode_pdf_text_winansi(label);
        let _ = writeln!(
            stream,
            "BT /F2 11.0 Tf {:.3} {:.3} {:.3} rg {:.2} {:.2} Td ({safe_label}) Tj ET",
            TEXT_RGB.0, TEXT_RGB.1, TEXT_RGB.2, text_x, text_y
        );
        self.cursor_y += row_h;
        Ok(())
    }

    fn draw_wrapped_text(
        &mut self,
        text: &str,
        font: PdfFont,
        size_pt: f64,
        leading_pt: f64,
        rgb: (f64, f64, f64),
        left_indent_pt: f64,
    ) -> Result<()> {
        let avail_w = (self.content_width() - left_indent_pt).max(60.0);
        let lines = self.lines(text, avail_w, size_pt, font)?;
        self.draw_lines(lines, font, size_pt, leading_pt, rgb, left_indent_pt);
        Ok(())
    }

    fn draw_lines(
        &mut self,
        lines: Vec<Line>,
        font: PdfFont,
        size_pt: f64,
        leading_pt: f64,
        rgb: (f64, f64, f64),
        left_indent_pt: f64,
    ) {
        for line in lines {
            if self.used_height() > 0.0 && leading_pt > self.remaining_height() {
                self.new_page();
            }
            let baseline_y = self.pdf_y(self.cursor_y + size_pt);
            let x = MARGIN_X_PT + left_indent_pt;
            let stream = self.current_stream();
            match line {
                Line::Shaped(row) => row.paint(stream, x, baseline_y, size_pt, rgb),
                Line::Standard(text) => {
                    let escaped = encode_pdf_text_winansi(&text);
                    let _ = writeln!(
                        stream,
                        "BT /{} {:.2} Tf {:.3} {:.3} {:.3} rg {:.2} {:.2} Td ({escaped}) Tj ET",
                        font.resource_name(),
                        size_pt,
                        rgb.0,
                        rgb.1,
                        rgb.2,
                        x,
                        baseline_y
                    );
                }
            }
            self.cursor_y += leading_pt;
        }
    }

    fn draw_code_block(&mut self, code: &str) -> Result<()> {
        let leading = CODE_SIZE_PT * 1.35;
        let pad = 6.0;
        let lines = self.lines(
            code,
            self.content_width() - 2.0 * pad,
            CODE_SIZE_PT,
            PdfFont::Mono,
        )?;
        let box_h = (lines.len().max(1) as f64) * leading + 2.0 * pad;
        if self.used_height() > 0.0
            && box_h > self.remaining_height()
            && box_h <= self.content_height()
        {
            self.new_page();
        }
        let rect_bottom_y = self.pdf_y(self.cursor_y + box_h);
        let cw = self.content_width();
        let stream = self.current_stream();
        let _ = writeln!(
            stream,
            "q {:.3} {:.3} {:.3} rg {:.2} {:.2} {:.2} {:.2} re f Q",
            CODE_BG_RGB.0, CODE_BG_RGB.1, CODE_BG_RGB.2, MARGIN_X_PT, rect_bottom_y, cw, box_h
        );
        self.cursor_y += pad;
        self.draw_lines(
            lines,
            PdfFont::Mono,
            CODE_SIZE_PT,
            leading,
            self.text_rgb,
            pad,
        );
        self.cursor_y += pad;
        Ok(())
    }

    fn draw_blockquote(&mut self, text: &str) -> Result<()> {
        let start_y = self.cursor_y;
        let start_page = self.pages.len() - 1;
        self.draw_wrapped_text(
            text,
            PdfFont::Regular,
            BODY_SIZE_PT,
            BODY_LEADING_PT,
            META_RGB,
            14.0,
        )?;
        if self.pages.len() - 1 == start_page {
            let top_y = self.pdf_y(start_y);
            let bot_y = self.pdf_y(self.cursor_y);
            let bar_x = MARGIN_X_PT + 4.0;
            let stream = self.current_stream();
            let _ = writeln!(
                stream,
                "q {:.3} {:.3} {:.3} RG 1.5 w {:.2} {:.2} m {:.2} {:.2} l S Q",
                FRAME_RGB.0, FRAME_RGB.1, FRAME_RGB.2, bar_x, top_y, bar_x, bot_y
            );
        }
        Ok(())
    }

    fn draw_horizontal_rule(&mut self) {
        if self.remaining_height() < 12.0 {
            self.new_page();
        }
        let y = self.pdf_y(self.cursor_y + 4.0);
        let x0 = MARGIN_X_PT;
        let x1 = self.page_w - MARGIN_X_PT;
        let stream = self.current_stream();
        let _ = writeln!(
            stream,
            "q {:.3} {:.3} {:.3} RG {:.2} w {:.2} {:.2} m {:.2} {:.2} l S Q",
            FRAME_RGB.0, FRAME_RGB.1, FRAME_RGB.2, FRAME_WIDTH_PT, x0, y, x1, y
        );
        self.cursor_y += 8.0;
    }

    fn add_image(&mut self, img: &RgbaImage) -> Result<String> {
        let name = format!("Im{}", self.images.len() + 1);
        // Composite RGBA onto white background for clean opaque RGB FlateDecode XObject.
        let mut rgb = Vec::with_capacity((img.width as usize) * (img.height as usize) * 3);
        for &[r0, g0, b0, a0] in img.pixels.as_chunks::<4>().0 {
            let a = u16::from(a0);
            let inv = 255 - a;
            let r = ((u16::from(r0) * a + 255 * inv) / 255) as u8;
            let g = ((u16::from(g0) * a + 255 * inv) / 255) as u8;
            let b = ((u16::from(b0) * a + 255 * inv) / 255) as u8;
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&rgb).map_err(|e| {
            WalkthroughError::document_export(format!("PDF image deflate error: {e}"))
        })?;
        let compressed_rgb = encoder.finish().map_err(|e| {
            WalkthroughError::document_export(format!("PDF image deflate error: {e}"))
        })?;

        self.images.push(PdfImageObject {
            name: name.clone(),
            width: img.width,
            height: img.height,
            compressed_rgb,
        });
        Ok(name)
    }

    fn draw_image(&mut self, image_name: &str, draw_w: f64, draw_h: f64) {
        let x = MARGIN_X_PT;
        let y = self.pdf_y(self.cursor_y + draw_h);
        let stream = self.current_stream();
        // Draw image scaled to (draw_w, draw_h) at (x, y)
        let _ = writeln!(
            stream,
            "q {:.2} 0 0 {:.2} {:.2} {:.2} cm /{image_name} Do Q",
            draw_w, draw_h, x, y
        );
        // Hairline frame around image
        let _ = writeln!(
            stream,
            "q {:.3} {:.3} {:.3} RG {:.2} w {:.2} {:.2} {:.2} {:.2} re S Q",
            FRAME_RGB.0, FRAME_RGB.1, FRAME_RGB.2, FRAME_WIDTH_PT, x, y, draw_w, draw_h
        );
        self.cursor_y += draw_h + 4.0;
    }

    fn finish(self) -> Result<(Vec<u8>, PdfLayoutReport)> {
        let page_count = self.pages.len();
        let image_count = self.images.len();

        // Object numbering plan:
        // 1 = Catalog
        // 2 = Pages
        // 3 = Info
        // 4 = Font F1 (Helvetica)
        // 5 = Font F2 (Helvetica-Bold)
        // 6 = Font F3 (Courier)
        // 7 .. 7 + image_count - 1 = Image XObjects
        // Next: document-local Unicode glyphs, then pairs of page and content objects.
        let first_image_id = 7usize;
        let first_font_object = first_image_id + image_count;
        let (extra_fonts, objects) = self.subset.objects(first_font_object);
        let first_page_id = first_font_object + objects.len();
        let total_objects = first_page_id + page_count * 2 - 1;

        let mut pdf = Vec::new();
        // Standard PDF 1.4 header + binary hint comment
        pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

        let mut offsets: Vec<usize> = vec![0; total_objects + 1];

        let write_obj = |buf: &mut Vec<u8>, offsets: &mut [usize], id: usize, body: &[u8]| {
            offsets[id] = buf.len();
            let header = format!("{id} 0 obj\n");
            buf.extend_from_slice(header.as_bytes());
            buf.extend_from_slice(body);
            if !body.ends_with(b"\n") {
                buf.push(b'\n');
            }
            buf.extend_from_slice(b"endobj\n");
        };

        // 1: Catalog
        write_obj(
            &mut pdf,
            &mut offsets,
            1,
            b"<< /Type /Catalog /Pages 2 0 R >>",
        );

        // 2: Pages
        let kids: Vec<String> = (0..page_count)
            .map(|i| format!("{} 0 R", first_page_id + i * 2))
            .collect();
        let pages_dict = format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_count
        );
        write_obj(&mut pdf, &mut offsets, 2, pages_dict.as_bytes());

        // 3: Info
        let info_title = encode_pdf_metadata_string(&self.title);
        let info_dict = format!(
            "<< /Title {info_title} /Creator (RustyWhisper) /Producer (RustyWhisper PDF Writer) >>"
        );
        write_obj(&mut pdf, &mut offsets, 3, info_dict.as_bytes());

        // 4, 5, 6: Standard Type1 fonts (WinAnsiEncoding)
        write_obj(
            &mut pdf,
            &mut offsets,
            4,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        );
        write_obj(
            &mut pdf,
            &mut offsets,
            5,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
        );
        write_obj(
            &mut pdf,
            &mut offsets,
            6,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>",
        );

        // Image XObjects
        let mut xobject_entries = String::new();
        for (idx, img) in self.images.iter().enumerate() {
            let obj_id = first_image_id + idx;
            let _ = write!(xobject_entries, "/{} {} 0 R ", img.name, obj_id);
            let mut body = Vec::new();
            let header = format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} \
/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
                img.width,
                img.height,
                img.compressed_rgb.len()
            );
            body.extend_from_slice(header.as_bytes());
            body.extend_from_slice(&img.compressed_rgb);
            body.extend_from_slice(b"\nendstream");
            write_obj(&mut pdf, &mut offsets, obj_id, &body);
        }

        let xobject_dict = if xobject_entries.is_empty() {
            String::new()
        } else {
            format!(" /XObject << {}>>", xobject_entries)
        };

        for (i, body) in objects.iter().enumerate() {
            write_obj(&mut pdf, &mut offsets, first_font_object + i, body);
        }
        // Page + Content Stream objects
        for (idx, content) in self.pages.iter().enumerate() {
            let page_id = first_page_id + idx * 2;
            let stream_id = page_id + 1;
            let page_dict = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] \
/Resources << /Font << /F1 4 0 R /F2 5 0 R /F3 6 0 R{extra_fonts} >>{xobject_dict} >> \
/Contents {stream_id} 0 R >>",
                self.page_w, self.page_h
            );
            write_obj(&mut pdf, &mut offsets, page_id, page_dict.as_bytes());

            let stream_bytes = content.as_bytes();
            let mut stream_body = Vec::new();
            let stream_header = format!("<< /Length {} >>\nstream\n", stream_bytes.len());
            stream_body.extend_from_slice(stream_header.as_bytes());
            stream_body.extend_from_slice(stream_bytes);
            stream_body.extend_from_slice(b"\nendstream");
            write_obj(&mut pdf, &mut offsets, stream_id, &stream_body);
        }

        // Cross-reference table
        let xref_offset = pdf.len();
        let xref_header = format!("xref\n0 {}\n0000000000 65535 f \n", total_objects + 1);
        pdf.extend_from_slice(xref_header.as_bytes());
        for &off in offsets.iter().skip(1) {
            let entry = format!("{off:010} 00000 n \n");
            pdf.extend_from_slice(entry.as_bytes());
        }

        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objects + 1
        );
        pdf.extend_from_slice(trailer.as_bytes());

        let report = PdfLayoutReport {
            page_count,
            embedded_images: image_count,
            title: self.title,
            page_width_pt: self.page_w.round() as u32,
            page_height_pt: self.page_h.round() as u32,
        };
        Ok((pdf, report))
    }
}

fn wrap_text(text: &str, max_width_pt: f64, font_size_pt: f64, font: PdfFont) -> Vec<String> {
    let char_w = (font_size_pt * font.avg_width_em()).max(1.0);
    let max_chars = ((max_width_pt / char_w).floor() as usize).max(12);
    let mut lines = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        if current.is_empty() {
            if word.chars().count() <= max_chars {
                current.push_str(word);
            } else {
                // Hard-wrap long token (URL / path)
                let mut chunk = String::new();
                for ch in word.chars() {
                    if chunk.chars().count() >= max_chars {
                        lines.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(ch);
                }
                current = chunk;
            }
        } else if current.chars().count() + 1 + word.chars().count() <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            if word.chars().count() <= max_chars {
                current.push_str(word);
            } else {
                let mut chunk = String::new();
                for ch in word.chars() {
                    if chunk.chars().count() >= max_chars {
                        lines.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(ch);
                }
                current = chunk;
            }
        }
    }

    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Map a Unicode scalar value to its WinAnsiEncoding (`cp1252`) byte, if representable.
const fn unicode_to_winansi_byte(ch: char) -> Option<u8> {
    match ch {
        '\u{0020}'..='\u{007E}' => Some(ch as u8),
        '\u{00A0}'..='\u{00FF}' => Some(ch as u8),
        '\u{20AC}' => Some(0x80), // €
        '\u{201A}' => Some(0x82), // ‚
        '\u{0192}' => Some(0x83), // ƒ
        '\u{201E}' => Some(0x84), // „
        '\u{2026}' => Some(0x85), // …
        '\u{2020}' => Some(0x86), // †
        '\u{2021}' => Some(0x87), // ‡
        '\u{02C6}' => Some(0x88), // ˆ
        '\u{2030}' => Some(0x89), // ‰
        '\u{0160}' => Some(0x8A), // Š
        '\u{2039}' => Some(0x8B), // ‹
        '\u{0152}' => Some(0x8C), // Œ
        '\u{017D}' => Some(0x8E), // Ž
        '\u{2018}' => Some(0x91), // ‘
        '\u{2019}' => Some(0x92), // ’
        '\u{201C}' => Some(0x93), // “
        '\u{201D}' => Some(0x94), // ”
        '\u{2022}' => Some(0x95), // •
        '\u{2013}' => Some(0x96), // –
        '\u{2014}' => Some(0x97), // —
        '\u{02DC}' => Some(0x98), // ˜
        '\u{2122}' => Some(0x99), // ™
        '\u{0161}' => Some(0x9A), // š
        '\u{203A}' => Some(0x9B), // ›
        '\u{0153}' => Some(0x9C), // œ
        '\u{017E}' => Some(0x9E), // ž
        '\u{0178}' => Some(0x9F), // Ÿ
        _ => None,
    }
}

/// Encode text for a PDF literal string `(...)` drawn with a `/WinAnsiEncoding` Type1 font.
///
/// Escapes `\`, `(`, `)`, emits printable ASCII directly, encodes WinAnsi typography and
/// Latin-1 accented characters (`0x80..=0xFF`) as 3-digit PDF octal escapes (`\ooo`), and
/// transliterates common non-WinAnsi symbols instead of emitting `?`.
#[must_use]
pub fn encode_pdf_text_winansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\t' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => out.push(' '),
            '\u{00AD}' | '\u{200B}' | '\u{FEFF}' => {}
            '\u{2192}' => out.push_str("->"),
            '\u{2190}' => out.push_str("<-"),
            '\u{2194}' => out.push_str("<->"),
            '\u{21D2}' => out.push_str("=>"),
            '\u{2264}' => out.push_str("<="),
            '\u{2265}' => out.push_str(">="),
            '\u{2260}' => out.push_str("!="),
            '\u{2010}' | '\u{2011}' => out.push('-'),
            '\u{2212}' => out.push_str("\\226"), // minus sign -> WinAnsi en dash
            '\u{25E6}' | '\u{25AA}' => out.push_str("\\225"), // secondary bullets -> WinAnsi bullet
            c => match unicode_to_winansi_byte(c) {
                Some(b) if (0x20..=0x7E).contains(&b) => out.push(b as char),
                Some(b) => {
                    let _ = write!(out, "\\{b:03o}");
                }
                None => out.push('?'),
            },
        }
    }
    out
}

/// Encode a PDF `/Info` metadata text string.
///
/// Pure printable ASCII strings are emitted as literal strings `(...)`; strings containing any
/// non-ASCII Unicode scalar value are emitted as PDF UTF-16BE hex strings prefixed with the
/// `\u{FEFF}` BOM (`<FEFF...>`).
#[must_use]
pub fn encode_pdf_metadata_string(input: &str) -> String {
    if input.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        let mut out = String::with_capacity(input.len() + 2);
        out.push('(');
        for ch in input.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '(' => out.push_str("\\("),
                ')' => out.push_str("\\)"),
                c => out.push(c),
            }
        }
        out.push(')');
        return out;
    }

    let mut hex = String::with_capacity(6 + input.len() * 4);
    hex.push_str("<FEFF");
    for unit in input.encode_utf16() {
        let _ = write!(hex, "{unit:04X}");
    }
    hex.push('>');
    hex
}
