//! Native OOXML `.docx` generator for walkthroughs and Markdown write-ups.
//!
//! Writes a valid ZIP archive containing:
//! - `[Content_Types].xml`
//! - `_rels/.rels`
//! - `docProps/core.xml` (`Made by OpenWhisper`)
//! - `docProps/app.xml`
//! - `word/styles.xml`
//! - `word/document.xml` (properly ordered `w:pPr`, `w:keepNext` per section, inline PNG drawings)
//! - `word/_rels/document.xml.rels`
//! - `word/media/imageN.png`

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

use ow_core::WalkthroughPageSize;
use zip::CompressionMethod;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::document::{page_dimensions_pt, parse_css_color};
use crate::error::{Result, WalkthroughError};
use crate::markdown::{
    MarkdownBlock, format_label, format_when, header_lines, paragraphs, parse_markdown_blocks,
    part_shot_count, strip_inline_markdown, walkthrough_parts,
};
use crate::snap::RgbaImage;
use crate::storage::{DOCX_NAME, DocumentFormat, Look, TITLE, Walkthrough};

const MARGIN_X_PT: f64 = 0.75 * 72.0;
const MARGIN_Y_PT: f64 = 0.70 * 72.0;
const MAX_IMAGE_HEIGHT_RATIO: f64 = 0.62;
const EMU_PER_PT: f64 = 12_700.0;
const TWIPS_PER_PT: f64 = 20.0;
const FRAME_HEX: &str = "DCD5CB";
const CODE_FILL_HEX: &str = "F4F1EC";
const META_HEX: &str = "6B645C";
const CAPTION_HEX: &str = "8A8278";
const CORAL_HEX: &str = "FF4F3A";
const FRAME_WIDTH_EMU: u64 = 7_620; // 0.6 pt

/// Write `folder/walkthrough.docx` and return its path.
pub fn write_docx(
    walkthrough: &Walkthrough,
    folder: &Path,
    page_size: WalkthroughPageSize,
    format: &DocumentFormat,
) -> Result<PathBuf> {
    let bytes = render_docx_bytes(walkthrough, page_size, format)?;
    let path = folder.join(DOCX_NAME);
    let mut file = File::create(&path)?;
    file.write_all(&bytes)?;
    file.flush()?;
    Ok(path.to_path_buf())
}

/// Write an arbitrary Markdown write-up as a Word `.docx` document at `path`.
pub fn write_markdown_docx(
    markdown: &str,
    path: &Path,
    folder: &Path,
    title: &str,
    page_size: WalkthroughPageSize,
    look: &Look,
) -> Result<PathBuf> {
    let bytes = render_markdown_docx_bytes(markdown, folder, title, page_size, look)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.flush()?;
    Ok(path.to_path_buf())
}

/// Render a [`Walkthrough`] into OOXML `.docx` ZIP bytes in memory.
pub fn render_docx_bytes(
    walkthrough: &Walkthrough,
    page_size: WalkthroughPageSize,
    format: &DocumentFormat,
) -> Result<Vec<u8>> {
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

    let mut builder = DocxBuilder::new(page_size, doc_title, "Segoe UI".to_owned());
    let parts = walkthrough_parts(walkthrough);
    let shots = part_shot_count(&parts);

    if !effective_title.trim().is_empty() {
        builder.add_heading(1, effective_title.trim(), None);
    }
    for line in header_lines(walkthrough, shots, format) {
        builder.add_paragraph(ParagraphOpts {
            text: &line,
            size_pt: 9.5,
            color_hex: Some(META_HEX),
            bold: false,
            italic: false,
            keep_next: false,
            space_before_pt: 0.0,
            space_after_pt: 4.0,
            left_indent_pt: 0.0,
            shading_hex: None,
            left_border: false,
            bottom_border: false,
            font_override: None,
        });
    }

    for part in &parts {
        let has_shot = part.shot.as_deref().is_some_and(Path::is_file);
        if part.number > 0 {
            let step_text = if let Some(ref custom) = part.caption {
                if !custom.trim().is_empty() {
                    format!("Step {} — {}", part.number, custom.trim())
                } else {
                    format!("Step {}", part.number)
                }
            } else {
                format!("Step {}", part.number)
            };
            builder.add_paragraph(ParagraphOpts {
                text: &step_text,
                size_pt: 11.5,
                color_hex: Some(CORAL_HEX),
                bold: true,
                italic: false,
                keep_next: true,
                space_before_pt: 12.0,
                space_after_pt: 4.0,
                left_indent_pt: 0.0,
                shading_hex: None,
                left_border: false,
                bottom_border: false,
                font_override: None,
            });
        }

        let paras = paragraphs(&part.words);
        for (idx, para) in paras.iter().enumerate() {
            let keep_with_next = has_shot || idx + 1 < paras.len();
            builder.add_paragraph(ParagraphOpts {
                text: para,
                size_pt: 11.0,
                color_hex: None,
                bold: false,
                italic: false,
                keep_next: keep_with_next,
                space_before_pt: 0.0,
                space_after_pt: 6.0,
                left_indent_pt: 0.0,
                shading_hex: None,
                left_border: false,
                bottom_border: false,
                font_override: None,
            });
        }

        if let Some(ref shot_path) = part.shot
            && let Ok(img) = RgbaImage::load_png(shot_path)
            && let Ok(png_bytes) = img.to_png_bytes()
        {
            let alt = format_label(part, " · ", "");
            builder.add_image(&png_bytes, img.width, img.height, &alt, format.captions);
            if format.captions {
                builder.add_paragraph(ParagraphOpts {
                    text: &alt,
                    size_pt: 8.5,
                    color_hex: Some(CAPTION_HEX),
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 3.0,
                    space_after_pt: 10.0,
                    left_indent_pt: 0.0,
                    shading_hex: None,
                    left_border: false,
                    bottom_border: false,
                    font_override: None,
                });
            }
        }
    }

    builder.finish()
}

/// Render arbitrary Markdown into OOXML `.docx` ZIP bytes in memory.
pub fn render_markdown_docx_bytes(
    markdown: &str,
    folder: &Path,
    title: &str,
    page_size: WalkthroughPageSize,
    look: &Look,
) -> Result<Vec<u8>> {
    let font_name = if look.font.trim().is_empty() {
        "Segoe UI".to_owned()
    } else {
        look.font.trim().to_owned()
    };
    let text_hex = parse_css_color(&look.text_color).map(rgb_to_hex);
    let heading_hex = parse_css_color(&look.heading_color)
        .map(rgb_to_hex)
        .or_else(|| text_hex.clone());

    let mut builder = DocxBuilder::new(
        page_size,
        if title.trim().is_empty() {
            TITLE.to_owned()
        } else {
            title.trim().to_owned()
        },
        font_name,
    );

    let blocks = parse_markdown_blocks(markdown);
    for block in blocks {
        match block {
            MarkdownBlock::Heading { level, text } => {
                let clean = strip_inline_markdown(&text);
                builder.add_heading(level, &clean, heading_hex.as_deref());
            }
            MarkdownBlock::Paragraph(text) => {
                let clean = strip_inline_markdown(&text);
                builder.add_paragraph(ParagraphOpts {
                    text: &clean,
                    size_pt: 11.0,
                    color_hex: text_hex.as_deref(),
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 0.0,
                    space_after_pt: 6.0,
                    left_indent_pt: 0.0,
                    shading_hex: None,
                    left_border: false,
                    bottom_border: false,
                    font_override: None,
                });
            }
            MarkdownBlock::BulletItem { indent, text } => {
                let clean = format!("• {}", strip_inline_markdown(&text));
                builder.add_paragraph(ParagraphOpts {
                    text: &clean,
                    size_pt: 11.0,
                    color_hex: text_hex.as_deref(),
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 0.0,
                    space_after_pt: 4.0,
                    left_indent_pt: 14.0 + (indent as f64) * 14.0,
                    shading_hex: None,
                    left_border: false,
                    bottom_border: false,
                    font_override: None,
                });
            }
            MarkdownBlock::OrderedItem {
                indent,
                number,
                text,
            } => {
                let clean = format!("{number}. {}", strip_inline_markdown(&text));
                builder.add_paragraph(ParagraphOpts {
                    text: &clean,
                    size_pt: 11.0,
                    color_hex: text_hex.as_deref(),
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 0.0,
                    space_after_pt: 4.0,
                    left_indent_pt: 14.0 + (indent as f64) * 14.0,
                    shading_hex: None,
                    left_border: false,
                    bottom_border: false,
                    font_override: None,
                });
            }
            MarkdownBlock::CodeBlock { code, .. } => {
                builder.add_paragraph(ParagraphOpts {
                    text: &code,
                    size_pt: 9.5,
                    color_hex: text_hex.as_deref(),
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 4.0,
                    space_after_pt: 6.0,
                    left_indent_pt: 8.0,
                    shading_hex: Some(CODE_FILL_HEX),
                    left_border: false,
                    bottom_border: false,
                    font_override: Some("Consolas"),
                });
            }
            MarkdownBlock::BlockQuote(text) => {
                let clean = strip_inline_markdown(&text);
                builder.add_paragraph(ParagraphOpts {
                    text: &clean,
                    size_pt: 11.0,
                    color_hex: Some(META_HEX),
                    bold: false,
                    italic: true,
                    keep_next: false,
                    space_before_pt: 4.0,
                    space_after_pt: 6.0,
                    left_indent_pt: 14.0,
                    shading_hex: None,
                    left_border: true,
                    bottom_border: false,
                    font_override: None,
                });
            }
            MarkdownBlock::HorizontalRule => {
                builder.add_paragraph(ParagraphOpts {
                    text: "",
                    size_pt: 6.0,
                    color_hex: None,
                    bold: false,
                    italic: false,
                    keep_next: false,
                    space_before_pt: 4.0,
                    space_after_pt: 6.0,
                    left_indent_pt: 0.0,
                    shading_hex: None,
                    left_border: false,
                    bottom_border: true,
                    font_override: None,
                });
            }
            MarkdownBlock::Image { alt, target } => {
                let candidate = Path::new(&target);
                let path = if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    folder.join(candidate)
                };
                if path.is_file()
                    && let Ok(img) = RgbaImage::load_png(&path)
                    && let Ok(png_bytes) = img.to_png_bytes()
                {
                    let has_caption = !alt.trim().is_empty();
                    builder.add_image(&png_bytes, img.width, img.height, alt.trim(), has_caption);
                    if has_caption {
                        builder.add_paragraph(ParagraphOpts {
                            text: alt.trim(),
                            size_pt: 8.5,
                            color_hex: Some(CAPTION_HEX),
                            bold: false,
                            italic: false,
                            keep_next: false,
                            space_before_pt: 3.0,
                            space_after_pt: 8.0,
                            left_indent_pt: 0.0,
                            shading_hex: None,
                            left_border: false,
                            bottom_border: false,
                            font_override: None,
                        });
                    }
                }
            }
        }
    }

    builder.finish()
}

fn rgb_to_hex(rgb: (f64, f64, f64)) -> String {
    format!(
        "{:02X}{:02X}{:02X}",
        (rgb.0 * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.1 * 255.0).round().clamp(0.0, 255.0) as u8,
        (rgb.2 * 255.0).round().clamp(0.0, 255.0) as u8
    )
}

/// Escape text and attribute content for safe XML 1.0 serialization.
#[must_use]
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters (keep tab, LF, CR).
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

struct ParagraphOpts<'a> {
    text: &'a str,
    size_pt: f64,
    color_hex: Option<&'a str>,
    bold: bool,
    italic: bool,
    keep_next: bool,
    space_before_pt: f64,
    space_after_pt: f64,
    left_indent_pt: f64,
    shading_hex: Option<&'a str>,
    left_border: bool,
    bottom_border: bool,
    font_override: Option<&'a str>,
}

struct EmbeddedImage {
    rel_id: String,
    file_name: String,
    png_bytes: Vec<u8>,
}

struct DocxBuilder {
    page_w_pt: f64,
    page_h_pt: f64,
    title: String,
    default_font: String,
    body_xml: String,
    images: Vec<EmbeddedImage>,
    next_doc_pr_id: u32,
}

impl DocxBuilder {
    fn new(page_size: WalkthroughPageSize, title: String, default_font: String) -> Self {
        let (page_w_pt, page_h_pt) = page_dimensions_pt(page_size);
        Self {
            page_w_pt,
            page_h_pt,
            title,
            default_font,
            body_xml: String::new(),
            images: Vec::new(),
            next_doc_pr_id: 1,
        }
    }

    fn content_width_pt(&self) -> f64 {
        self.page_w_pt - 2.0 * MARGIN_X_PT
    }

    fn content_height_pt(&self) -> f64 {
        self.page_h_pt - 2.0 * MARGIN_Y_PT
    }

    fn add_heading(&mut self, level: u8, text: &str, color_hex: Option<&str>) {
        let size_pt: f64 = match level {
            1 => 22.0,
            2 => 15.0,
            3 => 13.0,
            _ => 11.5,
        };
        let outline_lvl = level.clamp(1, 9) - 1;
        let half_pts = (size_pt * 2.0).round() as u32;
        let before = if level == 1 { 0 } else { 160 };
        let after = if level == 1 { 100 } else { 80 };

        let _ = write!(
            self.body_xml,
            "<w:p><w:pPr><w:keepNext/><w:spacing w:before=\"{before}\" w:after=\"{after}\"/><w:outlineLvl w:val=\"{outline_lvl}\"/></w:pPr><w:r><w:rPr><w:b/><w:sz w:val=\"{half_pts}\"/><w:szCs w:val=\"{half_pts}\"/>"
        );
        if let Some(hex) = color_hex {
            let _ = write!(self.body_xml, "<w:color w:val=\"{}\"/>", xml_escape(hex));
        }
        let _ = write!(
            self.body_xml,
            "</w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            xml_escape(text)
        );
    }

    fn add_paragraph(&mut self, opts: ParagraphOpts<'_>) {
        // Strict w:pPr schema ordering: keepNext -> pBdr -> shd -> spacing -> ind
        self.body_xml.push_str("<w:p><w:pPr>");
        if opts.keep_next {
            self.body_xml.push_str("<w:keepNext/>");
        }
        if opts.left_border || opts.bottom_border {
            self.body_xml.push_str("<w:pBdr>");
            if opts.left_border {
                let _ = write!(
                    self.body_xml,
                    "<w:left w:val=\"single\" w:sz=\"6\" w:space=\"8\" w:color=\"{FRAME_HEX}\"/>"
                );
            }
            if opts.bottom_border {
                let _ = write!(
                    self.body_xml,
                    "<w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"4\" w:color=\"{FRAME_HEX}\"/>"
                );
            }
            self.body_xml.push_str("</w:pBdr>");
        }
        if let Some(fill) = opts.shading_hex {
            let _ = write!(
                self.body_xml,
                "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{}\"/>",
                xml_escape(fill)
            );
        }
        let before_twips = (opts.space_before_pt * TWIPS_PER_PT).round() as u32;
        let after_twips = (opts.space_after_pt * TWIPS_PER_PT).round() as u32;
        let _ = write!(
            self.body_xml,
            "<w:spacing w:before=\"{before_twips}\" w:after=\"{after_twips}\" w:line=\"348\" w:lineRule=\"auto\"/>"
        );
        if opts.left_indent_pt > 0.0 {
            let left_twips = (opts.left_indent_pt * TWIPS_PER_PT).round() as u32;
            let _ = write!(self.body_xml, "<w:ind w:left=\"{left_twips}\"/>");
        }
        self.body_xml.push_str("</w:pPr>");

        if !opts.text.is_empty() {
            let half_pts = (opts.size_pt * 2.0).round() as u32;
            self.body_xml.push_str("<w:r><w:rPr>");
            if let Some(font) = opts.font_override {
                let f = xml_escape(font);
                let _ = write!(
                    self.body_xml,
                    "<w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:cs=\"{f}\"/>"
                );
            }
            if opts.bold {
                self.body_xml.push_str("<w:b/>");
            }
            if opts.italic {
                self.body_xml.push_str("<w:i/>");
            }
            if let Some(hex) = opts.color_hex {
                let _ = write!(self.body_xml, "<w:color w:val=\"{}\"/>", xml_escape(hex));
            }
            let _ = write!(
                self.body_xml,
                "<w:sz w:val=\"{half_pts}\"/><w:szCs w:val=\"{half_pts}\"/></w:rPr>"
            );
            for (idx, line) in opts.text.split('\n').enumerate() {
                if idx > 0 {
                    self.body_xml.push_str("<w:br/>");
                }
                let _ = write!(
                    self.body_xml,
                    "<w:t xml:space=\"preserve\">{}</w:t>",
                    xml_escape(line)
                );
            }
            self.body_xml.push_str("</w:r>");
        }
        self.body_xml.push_str("</w:p>");
    }

    fn add_image(
        &mut self,
        png_bytes: &[u8],
        img_w: u32,
        img_h: u32,
        alt_text: &str,
        keep_with_caption: bool,
    ) {
        let index = self.images.len() + 1;
        // rId1 is reserved for styles.xml
        let rel_id = format!("rId{}", index + 1);
        let file_name = format!("image{index}.png");
        self.images.push(EmbeddedImage {
            rel_id: rel_id.clone(),
            file_name: file_name.clone(),
            png_bytes: png_bytes.to_vec(),
        });

        let max_w = self.content_width_pt();
        let max_h = self.content_height_pt() * MAX_IMAGE_HEIGHT_RATIO;
        let w = f64::from(img_w.max(1));
        let h = f64::from(img_h.max(1));
        let scale = (max_w / w).min(max_h / h);
        let cx = ((w * scale) * EMU_PER_PT).round().max(1.0) as u64;
        let cy = ((h * scale) * EMU_PER_PT).round().max(1.0) as u64;
        let doc_pr_id = self.next_doc_pr_id;
        self.next_doc_pr_id += 1;
        let escaped_alt = xml_escape(alt_text);
        let escaped_name = xml_escape(&file_name);

        let keep_xml = if keep_with_caption {
            "<w:keepNext/>"
        } else {
            ""
        };
        let _ = write!(
            self.body_xml,
            "<w:p><w:pPr>{keep_xml}<w:spacing w:before=\"40\" w:after=\"40\"/></w:pPr>\
<w:r><w:drawing>\
<wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
<wp:extent cx=\"{cx}\" cy=\"{cy}\"/>\
<wp:docPr id=\"{doc_pr_id}\" name=\"{escaped_name}\" descr=\"{escaped_alt}\"/>\
<wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>\
<a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
<a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
<pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
<pic:nvPicPr><pic:cNvPr id=\"{doc_pr_id}\" name=\"{escaped_name}\"/><pic:cNvPicPr/></pic:nvPicPr>\
<pic:blipFill><a:blip r:embed=\"{rel_id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
<pic:spPr>\
<a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>\
<a:ln w=\"{FRAME_WIDTH_EMU}\"><a:solidFill><a:srgbClr val=\"{FRAME_HEX}\"/></a:solidFill></a:ln>\
</pic:spPr>\
</pic:pic>\
</a:graphicData></a:graphic>\
</wp:inline></w:drawing></w:r></w:p>"
        );
    }

    fn finish(self) -> Result<Vec<u8>> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o600);

            write_zip_entry(
                &mut zip,
                "[Content_Types].xml",
                content_types_xml().as_bytes(),
                options,
            )?;
            write_zip_entry(&mut zip, "_rels/.rels", root_rels_xml().as_bytes(), options)?;
            write_zip_entry(
                &mut zip,
                "docProps/core.xml",
                core_props_xml(&self.title).as_bytes(),
                options,
            )?;
            write_zip_entry(
                &mut zip,
                "docProps/app.xml",
                app_props_xml().as_bytes(),
                options,
            )?;
            write_zip_entry(
                &mut zip,
                "word/styles.xml",
                styles_xml(&self.default_font).as_bytes(),
                options,
            )?;
            write_zip_entry(
                &mut zip,
                "word/_rels/document.xml.rels",
                document_rels_xml(&self.images).as_bytes(),
                options,
            )?;
            write_zip_entry(
                &mut zip,
                "word/document.xml",
                document_xml(&self.body_xml, self.page_w_pt, self.page_h_pt).as_bytes(),
                options,
            )?;

            for img in &self.images {
                let entry_path = format!("word/media/{}", img.file_name);
                // PNG is already compressed; store or deflate cleanly.
                let img_opts = SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Stored)
                    .unix_permissions(0o600);
                write_zip_entry(&mut zip, &entry_path, &img.png_bytes, img_opts)?;
            }

            zip.finish().map_err(|e| {
                WalkthroughError::document_export(format!("DOCX zip finish error: {e}"))
            })?;
        }
        Ok(cursor.into_inner())
    }
}

fn write_zip_entry<W: std::io::Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    data: &[u8],
    options: SimpleFileOptions,
) -> Result<()> {
    zip.start_file(name, options).map_err(|e| {
        WalkthroughError::document_export(format!("DOCX zip entry error ({name}): {e}"))
    })?;
    zip.write_all(data)?;
    Ok(())
}

fn content_types_xml() -> String {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>
"#
    .to_owned()
}

fn root_rels_xml() -> String {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>
"#
    .to_owned()
}

fn core_props_xml(title: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>{}</dc:title>
  <dc:creator></dc:creator>
  <dc:description>Made by RustyWhisper</dc:description>
  <cp:lastModifiedBy></cp:lastModifiedBy>
  <cp:revision>1</cp:revision>
</cp:coreProperties>
"#,
        xml_escape(title)
    )
}

fn app_props_xml() -> String {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>RustyWhisper</Application>
</Properties>
"#
    .to_owned()
}

fn styles_xml(default_font: &str) -> String {
    let font = xml_escape(default_font);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>
        <w:sz w:val="22"/>
        <w:szCs w:val="22"/>
      </w:rPr>
    </w:rPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:pPr>
      <w:spacing w:after="0" w:line="240" w:lineRule="auto"/>
    </w:pPr>
    <w:rPr>
      <w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:cs="{font}"/>
      <w:sz w:val="22"/>
      <w:szCs w:val="22"/>
    </w:rPr>
  </w:style>
</w:styles>
"#
    )
}

fn document_rels_xml(images: &[EmbeddedImage]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
"#,
    );
    for img in images {
        let _ = writeln!(
            xml,
            "  <Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/{}\"/>",
            xml_escape(&img.rel_id),
            xml_escape(&img.file_name)
        );
    }
    xml.push_str("</Relationships>\n");
    xml
}

fn document_xml(body_xml: &str, page_w_pt: f64, page_h_pt: f64) -> String {
    let w_twips = (page_w_pt * TWIPS_PER_PT).round() as u32;
    let h_twips = (page_h_pt * TWIPS_PER_PT).round() as u32;
    let mx_twips = (MARGIN_X_PT * TWIPS_PER_PT).round() as u32;
    let my_twips = (MARGIN_Y_PT * TWIPS_PER_PT).round() as u32;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
  <w:body>{body_xml}<w:sectPr><w:pgSz w:w="{w_twips}" w:h="{h_twips}"/><w:pgMar w:top="{my_twips}" w:right="{mx_twips}" w:bottom="{my_twips}" w:left="{mx_twips}" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body>
</w:document>
"#
    )
}
