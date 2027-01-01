//! Walkthrough Markdown exporter, shared document formatting helpers, and a
//! lightweight Markdown block parser used by the PDF and Word write-up renderers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, FixedOffset, Timelike};
use regex::Regex;

use crate::error::Result;
use crate::storage::{
    DocumentFormat, MARKDOWN_NAME, Walkthrough, absolutize_lexical, relative_posix, tidy_text,
    write_utf8_lf,
};

/// Standard attribution line included when `DocumentFormat::about` is enabled.
pub const ABOUT_LINE: &str = "Spoken notes with screenshots, transcribed by RustyWhisper.";
/// Explanation of section order appended to `ABOUT_LINE` when screenshots are present.
pub const ORDER_LINE: &str = "Each screenshot comes right after the words that describe it.";

/// One renderable section derived from a [`Walkthrough`].
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPart {
    pub words: String,
    pub shot: Option<PathBuf>,
    /// 1-based screenshot index, or `0` for a trailing text-only section.
    pub number: usize,
    pub kept_at_s: Option<f64>,
    pub caption: Option<String>,
}

/// Extract the non-empty sections of `walkthrough` with sequential 1-based screenshot numbers.
#[must_use]
pub fn walkthrough_parts(walkthrough: &Walkthrough) -> Vec<RenderPart> {
    let mut parts = Vec::new();
    let mut shots = 0usize;
    for section in &walkthrough.sections {
        let words = tidy_text(&section.text);
        let number = if section.shot.is_some() {
            shots += 1;
            shots
        } else if words.is_empty() {
            continue;
        } else {
            0
        };
        parts.push(RenderPart {
            words,
            shot: section.shot.clone(),
            number,
            kept_at_s: section.kept_at_s,
            caption: section.caption.clone(),
        });
    }
    parts
}

/// Count how many [`RenderPart`] items include a screenshot.
#[must_use]
pub fn part_shot_count(parts: &[RenderPart]) -> usize {
    parts.iter().filter(|p| p.number > 0).count()
}

/// Split text into non-empty paragraphs separated by blank lines.
#[must_use]
pub fn paragraphs(words: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    for line in words.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                result.push(current.join("\n").trim().to_owned());
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        let joined = current.join("\n").trim().to_owned();
        if !joined.is_empty() {
            result.push(joined);
        }
    }
    result
}

/// Format elapsed seconds as `M:SS`, or `H:MM:SS` from one hour upward.
#[must_use]
pub fn clock(seconds: f64) -> String {
    let whole = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let hours = whole / 3600;
    let rest = whole % 3600;
    let minutes = rest / 60;
    let secs = rest % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Format a timestamp as `Tue, Oct 20, 2026, 2:32 PM`.
#[must_use]
pub fn format_when(started_at: DateTime<FixedOffset>) -> String {
    let dow = started_at.format("%a");
    let mon = started_at.format("%b");
    let day = started_at.day();
    let year = started_at.year();
    let (is_pm, hour12) = started_at.hour12();
    let am_pm = if is_pm { "PM" } else { "AM" };
    let minute = started_at.minute();
    format!("{dow}, {mon} {day}, {year}, {hour12}:{minute:02} {am_pm}")
}

/// Format the details metadata line: `Tue, Oct 20, 2026, 2:32 PM · 2:16 of speech · 3 screenshots`.
#[must_use]
pub fn format_meta(walkthrough: &Walkthrough, shots: usize) -> String {
    let count = match shots {
        0 => "no screenshots".to_owned(),
        1 => "1 screenshot".to_owned(),
        n => format!("{n} screenshots"),
    };
    format!(
        "{} · {} of speech · {count}",
        format_when(walkthrough.started_at),
        clock(walkthrough.duration_s)
    )
}

/// Format the about explanation line.
#[must_use]
pub fn format_about(shots: usize) -> String {
    if shots > 0 {
        format!("{ABOUT_LINE} {ORDER_LINE}")
    } else {
        ABOUT_LINE.to_owned()
    }
}

/// Build the subtitle lines under the heading according to `format`.
#[must_use]
pub fn header_lines(
    walkthrough: &Walkthrough,
    shots: usize,
    format: &DocumentFormat,
) -> Vec<String> {
    let mut lines = Vec::new();
    if format.details {
        lines.push(format_meta(walkthrough, shots));
    }
    if format.about {
        lines.push(format_about(shots));
    }
    lines
}

/// Return whether `text` is a generic auto-generated step placeholder like `"Step 1"` or `"Step 12"`.
#[must_use]
pub fn is_placeholder_step_title(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(prefix) = trimmed.get(..4) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("step") {
        return false;
    }
    let rest = &trimmed[4..];
    if !rest.starts_with(char::is_whitespace) {
        return false;
    }
    let digits = rest.trim_start();
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// If `text` begins with `"Step {step_number}"` (case-insensitive, on a number
/// boundary), return the remainder when `text` is either just that label or
/// followed by a heading separator (`—`, `–`, `-`, `:`).
fn strip_leading_step_prefix(text: &str, step_number: usize) -> Option<&str> {
    if step_number == 0 {
        return None;
    }
    let trimmed = text.trim();
    let prefix = trimmed.get(..4)?;
    if !prefix.eq_ignore_ascii_case("step") {
        return None;
    }
    let rest = &trimmed[4..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let num_str = step_number.to_string();
    let rest = rest.strip_prefix(&num_str)?;
    // Ensure we don't match "Step 1" inside "Step 10".
    if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let after = rest.trim_start();
    if after.is_empty() {
        return Some("");
    }
    let after_sep = after
        .strip_prefix('—')
        .or_else(|| after.strip_prefix('–'))
        .or_else(|| after.strip_prefix('-'))
        .or_else(|| after.strip_prefix(':'))?;
    Some(after_sep.trim())
}

/// Return whether `caption` is just the auto-generated default placeholder
/// (such as `"Step 1"` or `"step 1"`) for `step_number`.
#[must_use]
pub fn is_default_step_caption(caption: &str, step_number: usize) -> bool {
    strip_leading_step_prefix(caption, step_number).is_some_and(str::is_empty)
}

/// Format the step heading for PDF/DOCX exports without duplicating `"Step N"`.
#[must_use]
pub fn format_step_heading(part: &RenderPart) -> String {
    if let Some(ref custom) = part.caption {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            if let Some(rest) = strip_leading_step_prefix(trimmed, part.number) {
                return if rest.is_empty() {
                    format!("Step {}", part.number)
                } else {
                    format!("Step {} — {}", part.number, rest)
                };
            }
            return format!("Step {} — {}", part.number, trimmed);
        }
    }
    format!("Step {}", part.number)
}

/// Format a screenshot's label/caption (honoring custom `part.caption` when set).
#[must_use]
pub fn format_label(part: &RenderPart, before_time: &str, after_time: &str) -> String {
    if let Some(ref custom) = part.caption {
        let trimmed = custom.trim();
        if !trimmed.is_empty() && !is_default_step_caption(trimmed, part.number) {
            return match part.kept_at_s {
                Some(t) => format!("{trimmed}{before_time}{}{after_time}", clock(t)),
                None => trimmed.to_owned(),
            };
        }
    }
    let label = format!("Screenshot {}", part.number);
    match part.kept_at_s {
        Some(t) => format!("{label}{before_time}{}{after_time}", clock(t)),
        None => label,
    }
}

/// Join section texts with `[Screenshot N]` markers for History storage.
#[must_use]
pub fn marked_text(texts: &[String], shots: usize) -> String {
    let mut parts = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_owned());
        }
        if index < shots {
            parts.push(format!("[Screenshot {}]", index + 1));
        }
    }
    parts.join("\n\n")
}

/// Escape Markdown block markers (`#`, `>`, `+`, `*`, `-`, `1.`) at the start of spoken lines
/// so raw dictation never accidentally turns into headings or lists.
#[must_use]
pub fn escape_block_markers(words: &str) -> String {
    let mut out_lines = Vec::new();
    for line in words.split('\n') {
        out_lines.push(escape_line_marker(line));
    }
    out_lines.join("\n")
}

fn escape_line_marker(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return line.to_owned();
    }
    let rest = &line[i..];
    let first = bytes[i];
    if matches!(first, b'#' | b'>' | b'+' | b'*' | b'-') {
        return format!("{}\\{}", &line[..i], rest);
    }
    // Check ordered list marker: 1..=9 digits followed by '.' or ')' and then whitespace or EOL.
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) && digits < rest.len() {
        let punct = rest.as_bytes()[digits];
        if (punct == b'.' || punct == b')')
            && (digits + 1 == rest.len() || rest.as_bytes()[digits + 1].is_ascii_whitespace())
        {
            return format!("{}{}\\{}", &line[..i], &rest[..digits], &rest[digits..]);
        }
    }
    line.to_owned()
}

/// Format a Markdown image link target (relative to `folder`, or `<absolute path>`).
#[must_use]
pub fn image_target(path: &Path, folder: &Path, absolute: bool) -> String {
    let rel = if absolute {
        None
    } else {
        relative_posix(path, folder)
    };
    match rel {
        None => format!("<{}>", absolutize_lexical(path).display()),
        Some(r) => {
            if r.chars().any(|c| c.is_whitespace() || c == '(' || c == ')') {
                format!("<{r}>")
            } else {
                r
            }
        }
    }
}

/// Render `walkthrough` as Markdown with relative or absolute image links and optional step numbers.
#[must_use]
pub fn render_markdown(
    walkthrough: &Walkthrough,
    folder: &Path,
    absolute_images: bool,
    format: &DocumentFormat,
) -> String {
    let parts = walkthrough_parts(walkthrough);
    let shots = part_shot_count(&parts);
    let mut lines: Vec<String> = Vec::new();

    let effective_title = walkthrough
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(format.title.as_str());
    if !effective_title.trim().is_empty() {
        lines.push(format!("# {}", effective_title.trim()));
        lines.push(String::new());
    }

    let header = header_lines(walkthrough, shots, format);
    if !header.is_empty() {
        lines.push(format!("_{}_", header.join(". ")));
        lines.push(String::new());
    }

    for part in &parts {
        if format.step_numbers && part.number > 0 {
            lines.push(format!("## Step {}", part.number));
            lines.push(String::new());
        }
        if !part.words.is_empty() {
            lines.push(escape_block_markers(&part.words));
            lines.push(String::new());
        }
        if let Some(ref shot) = part.shot {
            let target = image_target(shot, folder, absolute_images);
            lines.push(format!("![{}]({target})", format_label(part, " (", ")")));
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

/// Write `folder/walkthrough.md` with LF line endings and relative image links.
pub fn write_markdown(
    walkthrough: &Walkthrough,
    folder: &Path,
    format: &DocumentFormat,
) -> Result<PathBuf> {
    let path = folder.join(MARKDOWN_NAME);
    let text = render_markdown(walkthrough, folder, false, format);
    write_utf8_lf(&path, &text)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Lightweight Markdown Block Parser (for Write-Up PDF & DOCX Exporters)
// ---------------------------------------------------------------------------

/// Regex matching Markdown image syntax `![alt](target)` or `![alt](<target> "title")`.
pub(crate) fn image_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"!\[([^\]\n]*)\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+"[^"\n]*")?\s*\)"#)
            .expect("valid image regex")
    })
}

/// Parsed block-level Markdown node for PDF and DOCX rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    BulletItem {
        indent: usize,
        text: String,
    },
    OrderedItem {
        indent: usize,
        number: String,
        text: String,
    },
    CodeBlock {
        language: String,
        code: String,
    },
    BlockQuote(String),
    HorizontalRule,
    Image {
        alt: String,
        target: String,
    },
}

/// Parse Markdown into a flat sequence of [`MarkdownBlock`]s suitable for paginated export.
#[must_use]
pub fn parse_markdown_blocks(markdown: &str) -> Vec<MarkdownBlock> {
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let img_re = image_regex();

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block
        if let Some(rest) = trimmed.strip_prefix("```") {
            let language = rest.trim().to_owned();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(MarkdownBlock::CodeBlock {
                language,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // Horizontal rule
        if is_horizontal_rule(trimmed) {
            blocks.push(MarkdownBlock::HorizontalRule);
            i += 1;
            continue;
        }

        // ATX Heading (# .. ######)
        if let Some((level, text)) = parse_atx_heading(trimmed) {
            blocks.push(MarkdownBlock::Heading { level, text });
            i += 1;
            continue;
        }

        // Standalone image line
        if let Some(caps) = img_re.captures(trimmed)
            && caps.get(0).is_some_and(|m| m.as_str() == trimmed)
        {
            let alt = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_owned();
            let raw_target = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let target = raw_target
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_owned();
            blocks.push(MarkdownBlock::Image { alt, target });
            i += 1;
            continue;
        }

        // Block quote
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(after) = t.strip_prefix('>') {
                    quote_lines.push(after.trim_start());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MarkdownBlock::BlockQuote(quote_lines.join("\n")));
            continue;
        }

        // Bullet list item
        if let Some((indent, text)) = parse_bullet_item(line) {
            blocks.push(MarkdownBlock::BulletItem { indent, text });
            i += 1;
            continue;
        }

        // Ordered list item
        if let Some((indent, number, text)) = parse_ordered_item(line) {
            blocks.push(MarkdownBlock::OrderedItem {
                indent,
                number,
                text,
            });
            i += 1;
            continue;
        }

        // Plain paragraph (accumulate contiguous lines until blank or block starter)
        let mut para = Vec::new();
        while i < lines.len() {
            let l = lines[i];
            let t = l.trim();
            if t.is_empty()
                || t.starts_with("```")
                || is_horizontal_rule(t)
                || parse_atx_heading(t).is_some()
                || t.starts_with('>')
                || parse_bullet_item(l).is_some()
                || parse_ordered_item(l).is_some()
                || img_re
                    .captures(t)
                    .and_then(|c| c.get(0))
                    .is_some_and(|m| m.as_str() == t)
            {
                break;
            }
            para.push(t);
            i += 1;
        }
        if !para.is_empty() {
            blocks.push(MarkdownBlock::Paragraph(para.join(" ")));
        }
    }

    blocks
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let non_space: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    non_space.len() >= 3
        && (non_space.iter().all(|&c| c == '-')
            || non_space.iter().all(|&c| c == '*')
            || non_space.iter().all(|&c| c == '_'))
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, String)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let text = after.trim().trim_end_matches('#').trim().to_owned();
    Some((hashes as u8, text))
}

fn parse_bullet_item(line: &str) -> Option<(usize, String)> {
    let indent = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let rest = &line[indent..];
    if rest.len() >= 2
        && matches!(rest.as_bytes()[0], b'-' | b'*' | b'+')
        && matches!(rest.as_bytes()[1], b' ' | b'\t')
    {
        Some((indent / 2, rest[2..].trim().to_owned()))
    } else {
        None
    }
}

fn parse_ordered_item(line: &str) -> Option<(usize, String, String)> {
    let indent = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let rest = &line[indent..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) || digits + 1 >= rest.len() {
        return None;
    }
    let punct = rest.as_bytes()[digits];
    let space = rest.as_bytes()[digits + 1];
    if (punct == b'.' || punct == b')') && (space == b' ' || space == b'\t') {
        let num = rest[..digits].to_owned();
        let text = rest[digits + 2..].trim().to_owned();
        Some((indent / 2, num, text))
    } else {
        None
    }
}

/// Strip simple inline Markdown formatting markers (`**`, `*`, `` ` ``, `[text](url)`) for plain
/// PDF text streams while preserving readable text.
#[must_use]
pub fn strip_inline_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Escaped punctuation (e.g. `\#`, `\-`, `1\.`)
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        // Markdown link [label](url)
        if chars[i] == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let after_bracket = i + 1 + close_bracket + 1;
            if after_bracket < chars.len()
                && chars[after_bracket] == '('
                && let Some(close_paren) = chars[after_bracket + 1..].iter().position(|&c| c == ')')
            {
                for &c in &chars[i + 1..i + 1 + close_bracket] {
                    out.push(c);
                }
                i = after_bracket + 1 + close_paren + 1;
                continue;
            }
        }
        // Skip emphasis / inline code delimiters
        if chars[i] == '`' {
            i += 1;
            continue;
        }
        if (chars[i] == '*' || chars[i] == '_') && i + 1 < chars.len() && chars[i + 1] == chars[i] {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}
