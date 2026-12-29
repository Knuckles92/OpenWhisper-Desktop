//! Local knowledge-folder document indexers (`.txt`, `.md`, `.docx`, `.pptx`, `.xlsx`
//! via `zip` + `quick-xml`) and combined read-source provider for meeting agents.
//!
//! Mirrors OpenWhisper's `meeting/context_folder.py` (`A29-24`, `A29-41`).

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::agent::tools::ReadSourceProvider;
use crate::error::{MeetingError, MeetingResult};
use crate::intel::recall::MeetingRecallService;

/// Maximum per-file size read during knowledge-folder indexing (10 MiB).
pub const MAX_KNOWLEDGE_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Maximum excerpt length returned per hit.
pub const MAX_EXCERPT_CHARS: usize = 600;

/// Supported file extensions indexed in the knowledge folder.
pub const SUPPORTED_KNOWLEDGE_EXTS: &[&str] = &["txt", "md", "pdf", "docx", "pptx", "xlsx"];

/// One search match from the local knowledge folder (`file:<relative_path>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeFileHit {
    pub reference: String,
    pub relative_path: String,
    pub excerpt: String,
    pub score: usize,
}

/// Extract plain text from `.txt`, `.md`, `.pdf`, `.docx`, `.pptx`, or `.xlsx` files.
pub fn extract_document_text(path: &Path) -> MeetingResult<String> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_KNOWLEDGE_FILE_BYTES {
        return Err(MeetingError::Validation(format!(
            "Knowledge file exceeds maximum size: {}",
            path.display()
        )));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "txt" | "md" => extract_plain_bytes(&std::fs::read(path)?),
        "pdf" => extract_pdf_text_bytes(&std::fs::read(path)?),
        "docx" => extract_ooxml_text(path, |name| {
            name == "word/document.xml"
                || name.starts_with("word/header")
                || name.starts_with("word/footer")
        }),
        "pptx" => extract_ooxml_text(path, |name| {
            name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
        }),
        "xlsx" => extract_ooxml_text(path, |name| {
            name == "xl/sharedStrings.xml"
                || (name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml"))
        }),
        other => Err(MeetingError::Validation(format!(
            "Unsupported knowledge file extension: .{other}"
        ))),
    }
}

/// Decode plain-text bytes (`meeting.context_folder.py` `_extract_plain`):
/// - Rejects binary files containing a NUL byte in the first 8192 bytes.
/// - Strips UTF-8 BOM (`\xEF\xBB\xBF`).
/// - Decodes valid UTF-8, falling back to Latin-1 (`ISO-8859-1`) when invalid UTF-8 bytes appear.
/// - Normalizes `\r\n` / `\r` line endings to `\n`.
pub fn extract_plain_bytes(raw: &[u8]) -> MeetingResult<String> {
    let probe_len = raw.len().min(8_192);
    if raw[..probe_len].contains(&0) {
        return Err(MeetingError::Validation(
            "Binary file is not supported in the knowledge folder.".to_owned(),
        ));
    }
    let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let decoded = match std::str::from_utf8(body) {
        Ok(s) => s.to_owned(),
        Err(_) => body.iter().map(|&b| char::from(b)).collect(),
    };
    Ok(decoded.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Sanitize embedded `sg_<hex6+>` tokens in untrusted read-source excerpts so agents cannot
/// accidentally copy foreign segment IDs into current-meeting `evidence`
/// (`meeting.context_folder.py` & `meeting.recall.py` `_sanitize`).
#[must_use]
pub fn sanitize_foreign_segment_ids(text: &str) -> String {
    if !text.contains("sg_") {
        return text.to_owned();
    }
    let Ok(re) = regex::Regex::new(r"\bsg_[0-9a-fA-F]{6,}\b") else {
        return text.to_owned();
    };
    re.replace_all(text, "[segment-ref]").into_owned()
}

fn is_excluded_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "venv" | ".venv" | "__pycache__" | ".git" | ".obsidian" | ".trash"
        )
}

fn extract_ooxml_text<F>(path: &Path, include_member: F) -> MeetingResult<String>
where
    F: Fn(&str) -> bool,
{
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| MeetingError::Validation(format!("Invalid OOXML archive: {e}")))?;

    let mut member_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            archive
                .by_index(i)
                .ok()
                .map(|entry| entry.name().to_owned())
        })
        .filter(|name| include_member(name))
        .collect();
    member_names.sort();

    let mut chunks = Vec::new();
    for name in member_names {
        let Ok(mut entry) = archive.by_name(&name) else {
            continue;
        };
        let mut xml = String::new();
        if entry.read_to_string(&mut xml).is_err() {
            continue;
        }
        let text = collect_xml_text(&xml);
        if !text.trim().is_empty() {
            chunks.push(text);
        }
    }
    Ok(chunks.join("\n"))
}

fn collect_xml_text(xml: &str) -> String {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Text(e)) => {
                let decoded = e.xml_content(Default::default());
                let t = decoded.trim();
                if !t.is_empty() {
                    if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                        out.push(' ');
                    }
                    out.push_str(t);
                }
            }
            Ok(Event::End(e)) => {
                let tag = e.local_name();
                if matches!(tag.as_ref(), "p" | "row" | "si" | "tr" | "br") && !out.ends_with('\n')
                {
                    out.push('\n');
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out.trim().to_owned()
}

/// Safe index over a user-selected local knowledge folder.
#[derive(Debug, Clone)]
pub struct KnowledgeFolderIndex {
    root: PathBuf,
}

impl KnowledgeFolderIndex {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve `relative_path` safely inside `self.root`, rejecting path traversal (`..`, root
    /// prefixes, `~/`), hidden dot-components (`.obsidian`, `.hidden.md`), and excluded folders
    /// (`node_modules`, `venv`).
    pub fn safe_resolve(&self, relative_path: &str) -> MeetingResult<PathBuf> {
        let normalized = relative_path.trim().replace('\\', "/");
        if normalized.is_empty() || normalized.starts_with('/') || normalized.starts_with("~/") {
            return Err(MeetingError::PermissionDenied(
                "Path traversal outside knowledge folder is forbidden.".to_owned(),
            ));
        }
        let rel = Path::new(&normalized);
        let mut saw_normal = false;
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(MeetingError::PermissionDenied(
                        "Path traversal outside knowledge folder is forbidden.".to_owned(),
                    ));
                }
                Component::Normal(part) => {
                    saw_normal = true;
                    let s = part.to_string_lossy();
                    if is_excluded_dir_name(&s) {
                        return Err(MeetingError::PermissionDenied(
                            "Hidden or excluded path inside knowledge folder is forbidden."
                                .to_owned(),
                        ));
                    }
                }
                Component::CurDir => {}
            }
        }
        if !saw_normal {
            return Err(MeetingError::PermissionDenied(
                "Path must name a file inside the knowledge folder.".to_owned(),
            ));
        }
        let candidate = self.root.join(rel);
        let canon_root = std::fs::canonicalize(&self.root)?;
        let canon_target = std::fs::canonicalize(&candidate)?;
        if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
            return Err(MeetingError::PermissionDenied(
                "Resolved path escapes the knowledge folder.".to_owned(),
            ));
        }
        Ok(canon_target)
    }

    /// Read a short excerpt from one specific relative file path inside the folder.
    pub fn read_passage(
        &self,
        relative_path: &str,
        max_chars: usize,
    ) -> MeetingResult<KnowledgeFileHit> {
        let resolved = self.safe_resolve(relative_path)?;
        let text = sanitize_foreign_segment_ids(&extract_document_text(&resolved)?);
        let excerpt: String = text.chars().take(max_chars.max(64)).collect();
        let norm_rel = relative_path.trim().replace('\\', "/");
        Ok(KnowledgeFileHit {
            reference: format!("file:{norm_rel}"),
            relative_path: norm_rel,
            excerpt,
            score: 1,
        })
    }

    /// Walk all supported files inside the knowledge folder and rank keyword matches.
    pub fn search(&self, query: &str, limit: usize) -> MeetingResult<Vec<KnowledgeFileHit>> {
        if !self.root.exists() || !self.root.is_dir() {
            return Ok(Vec::new());
        }
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| {
                t.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase()
            })
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let mut files = Vec::new();
        collect_supported_files(&self.root, &mut files);
        files.sort();

        let mut hits = Vec::new();
        for path in files {
            let Ok(raw_text) = extract_document_text(&path) else {
                continue;
            };
            let text = sanitize_foreign_segment_ids(&raw_text);
            let lower = text.to_lowercase();
            let rel = path
                .strip_prefix(&self.root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let rel_lower = rel.to_lowercase();
            let mut score = 0usize;
            let mut first_pos: Option<usize> = None;
            for tok in &tokens {
                let body_count = lower.matches(tok.as_str()).count();
                let path_bonus = usize::from(rel_lower.contains(tok.as_str()));
                score += body_count + path_bonus;
                if body_count > 0
                    && let Some(pos) = lower.find(tok.as_str())
                {
                    first_pos = Some(first_pos.map_or(pos, |cur| cur.min(pos)));
                }
            }
            if score == 0 {
                continue;
            }
            let excerpt = slice_around(&text, first_pos.unwrap_or(0), MAX_EXCERPT_CHARS);
            hits.push(KnowledgeFileHit {
                reference: format!("file:{rel}"),
                relative_path: rel,
                excerpt,
                score,
            });
        }

        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.relative_path.cmp(&b.relative_path))
        });
        hits.truncate(limit.clamp(1, 20));
        Ok(hits)
    }
}

fn collect_supported_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !is_excluded_dir_name(name) {
                collect_supported_files(&path, out);
            }
        } else if !name.starts_with('.')
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && SUPPORTED_KNOWLEDGE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
        {
            out.push(path);
        }
    }
}

fn slice_around(text: &str, byte_pos: usize, max_chars: usize) -> String {
    let char_pos = text
        .char_indices()
        .take_while(|(b, _)| *b < byte_pos)
        .count();
    let start_char = char_pos.saturating_sub(max_chars / 3);
    text.chars().skip(start_char).take(max_chars).collect()
}

/// Combines optional past-meeting recall and optional knowledge-folder search into one
/// [`ReadSourceProvider`] handed to `StoreToolHost`.
pub struct CombinedReadSources {
    current_meeting_id: String,
    recall: Option<Arc<MeetingRecallService>>,
    knowledge: Option<KnowledgeFolderIndex>,
}

impl CombinedReadSources {
    #[must_use]
    pub fn new(
        current_meeting_id: impl Into<String>,
        recall: Option<Arc<MeetingRecallService>>,
        knowledge: Option<KnowledgeFolderIndex>,
    ) -> Self {
        Self {
            current_meeting_id: current_meeting_id.into(),
            recall,
            knowledge,
        }
    }
}

impl ReadSourceProvider for CombinedReadSources {
    fn search_past_meetings(&self, query: &str, meeting_id: Option<&str>, limit: usize) -> Value {
        self.search_past_meetings_for(&self.current_meeting_id, query, meeting_id, limit)
    }

    fn search_past_meetings_for(
        &self,
        current_meeting_id: &str,
        query: &str,
        meeting_id: Option<&str>,
        limit: usize,
    ) -> Value {
        let Some(recall) = &self.recall else {
            return json!({
                "ok": true,
                "disabled": true,
                "hits": [],
                "text": "Past meeting recall is turned off in Settings."
            });
        };
        recall.recall_for_agent(query, meeting_id, Some(current_meeting_id), limit)
    }

    fn search_context_files(
        &self,
        query: &str,
        relative_path: Option<&str>,
        limit: usize,
    ) -> Value {
        let Some(index) = &self.knowledge else {
            return json!({
                "ok": true,
                "disabled": true,
                "hits": [],
                "text": "Knowledge folder is turned off in Settings."
            });
        };
        if let Some(rel) = relative_path.filter(|s| !s.trim().is_empty()) {
            return match index.read_passage(rel, MAX_EXCERPT_CHARS) {
                Ok(hit) => json!({
                    "ok": true,
                    "hits": [hit],
                    "text": format!("Read excerpt from file:{rel}.")
                }),
                Err(err) => json!({
                    "ok": false,
                    "hits": [],
                    "text": err.to_string(),
                }),
            };
        }
        match index.search(query, limit) {
            Ok(hits) => json!({
                "ok": true,
                "hits": hits,
                "text": if hits.is_empty() {
                    "No matching files found in the knowledge folder.".to_owned()
                } else {
                    format!("Found {} knowledge folder hit(s).", hits.len())
                }
            }),
            Err(err) => json!({
                "ok": false,
                "hits": [],
                "text": err.to_string(),
            }),
        }
    }
}

// ============================================================================
// Pure-Rust PDF text extraction (uncompressed & FlateDecode content streams)
// ============================================================================

/// Maximum decompressed bytes read from a single PDF content stream (16 MiB).
const MAX_PDF_STREAM_BYTES: u64 = 16 * 1024 * 1024;

/// Extract plain text from raw PDF bytes (`.pdf`) supporting both uncompressed and
/// `FlateDecode` content streams, `Tj`/`TJ`/`'`/`"` text operators, and literal/hex strings.
pub fn extract_pdf_text_bytes(raw: &[u8]) -> MeetingResult<String> {
    if raw.len() < 5 || !raw.windows(5).take(1024).any(|w| w == b"%PDF-") {
        return Err(MeetingError::Validation(
            "Invalid PDF header (missing %PDF- signature).".to_owned(),
        ));
    }

    let mut sections: Vec<String> = Vec::new();
    let mut pos = 0usize;

    while let Some(rel_idx) = find_subslice(&raw[pos..], b"stream") {
        let kw_pos = pos + rel_idx;
        // Verify `stream` is preceded by whitespace or `>>` (not part of another identifier like `endstream`).
        let valid_before =
            kw_pos == 0 || matches!(raw[kw_pos - 1], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b']');
        let after_kw = kw_pos + 6;
        // PDF 1.4 spec: `stream` keyword MUST be followed by `\r\n` or `\n` (some writers emit `\r`).
        let data_start =
            if after_kw + 1 < raw.len() && raw[after_kw] == b'\r' && raw[after_kw + 1] == b'\n' {
                Some(after_kw + 2)
            } else if after_kw < raw.len() && (raw[after_kw] == b'\n' || raw[after_kw] == b'\r') {
                Some(after_kw + 1)
            } else {
                None
            };

        let Some(data_start) = data_start.filter(|_| valid_before) else {
            pos = after_kw;
            continue;
        };

        let Some(end_rel) = find_subslice(&raw[data_start..], b"endstream") else {
            break;
        };
        let mut data_end = data_start + end_rel;
        // Strip trailing EOL before `endstream`.
        if data_end > data_start && raw[data_end - 1] == b'\n' {
            data_end -= 1;
        }
        if data_end > data_start && raw[data_end - 1] == b'\r' {
            data_end -= 1;
        }

        // Inspect preceding object dictionary (`<< ... >>`) to detect `/FlateDecode` and skip `/Image` XObjects.
        let dict_window_start = kw_pos.saturating_sub(2048);
        let dict_slice = &raw[dict_window_start..kw_pos];
        let dict_text = String::from_utf8_lossy(dict_slice);
        let dict_body = dict_text
            .rfind("<<")
            .map(|i| &dict_text[i..])
            .unwrap_or(&dict_text);

        let is_image = dict_body.contains("/Subtype") && dict_body.contains("/Image");
        if !is_image {
            let stream_bytes = &raw[data_start..data_end];
            let is_flate = dict_body.contains("/FlateDecode") || dict_body.contains("/Fl ");
            let decoded_buf: Vec<u8>;
            let content_bytes: &[u8] = if is_flate {
                match inflate_pdf_stream(stream_bytes) {
                    Some(buf) => {
                        decoded_buf = buf;
                        &decoded_buf
                    }
                    None => &[],
                }
            } else {
                stream_bytes
            };

            if !content_bytes.is_empty() {
                let text = extract_text_from_pdf_stream(content_bytes);
                if !text.is_empty() {
                    sections.push(text);
                }
            }
        }

        pos = data_start + end_rel + 9;
    }

    Ok(sections.join("\n"))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn inflate_pdf_stream(compressed: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut zlib = ZlibDecoder::new(compressed).take(MAX_PDF_STREAM_BYTES);
    if zlib.read_to_end(&mut out).is_ok() && !out.is_empty() {
        return Some(out);
    }
    out.clear();
    let mut raw_deflate = DeflateDecoder::new(compressed).take(MAX_PDF_STREAM_BYTES);
    if raw_deflate.read_to_end(&mut out).is_ok() && !out.is_empty() {
        return Some(out);
    }
    None
}

#[derive(Debug, Clone)]
enum PdfToken {
    ActualText(String),
    Str(String),
    Number(f64),
    Array(Vec<PdfToken>),
    Operator(String),
}

fn extract_text_from_pdf_stream(stream: &[u8]) -> String {
    let tokens = tokenize_pdf_stream(stream);
    let mut out = String::new();
    let mut operands: Vec<PdfToken> = Vec::new();
    let mut in_text = false;
    // A marked span can contain several text runs using font-local glyph
    // numbers. Its Unicode replacement is emitted once, at the first run.
    let mut mark_depth = 0usize;
    let mut replacement = None;

    for tok in tokens {
        match tok {
            PdfToken::Operator(op) => {
                match op.as_str() {
                    "BDC" | "BMC" => {
                        mark_depth += 1;
                        if replacement.is_none()
                            && op == "BDC"
                            && let Some(PdfToken::ActualText(text)) = operands.pop()
                        {
                            replacement = Some((mark_depth, text));
                        }
                    }
                    "EMC" => {
                        if matches!(replacement, Some((level, _)) if mark_depth == level) {
                            replacement = None;
                        }
                        mark_depth = mark_depth.saturating_sub(1);
                    }
                    "Tj" | "TJ" | "'" | "\"" if in_text && replacement.is_some() => {
                        if let Some((_, text)) = &mut replacement {
                            push_pdf_text(&mut out, text);
                            text.clear();
                        }
                    }
                    "BT" => {
                        in_text = true;
                    }
                    "ET" => {
                        in_text = false;
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    "T*" | "Td" | "TD" | "Tm" if in_text => {
                        if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                            out.push(' ');
                        }
                    }
                    "Tj" => {
                        if let Some(PdfToken::Str(s)) = operands.last() {
                            push_pdf_text(&mut out, s);
                        }
                    }
                    "'" | "\"" => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        if let Some(PdfToken::Str(s)) = operands.last() {
                            push_pdf_text(&mut out, s);
                        }
                    }
                    "TJ" => {
                        if let Some(PdfToken::Array(items)) = operands.last() {
                            for item in items {
                                match item {
                                    PdfToken::Str(s) => push_pdf_text(&mut out, s),
                                    PdfToken::Number(kern)
                                        if *kern < -120.0
                                            && !out.is_empty()
                                            && !out.ends_with([' ', '\n']) =>
                                    {
                                        out.push(' ');
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
                operands.clear();
            }
            other => {
                operands.push(other);
                if operands.len() > 64 {
                    operands.drain(0..32);
                }
            }
        }
    }

    let cleaned_lines: Vec<String> = out
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    cleaned_lines.join("\n")
}

fn push_pdf_text(out: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    out.push_str(piece);
}

fn tokenize_pdf_stream(data: &[u8]) -> Vec<PdfToken> {
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let n = data.len();

    while i < n {
        let b = data[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Comments `% ... \n`
        if b == b'%' {
            while i < n && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        // Literal string `(...)`
        if b == b'(' {
            let (s, next) = parse_pdf_literal_string(data, i + 1);
            tokens.push(PdfToken::Str(s));
            i = next;
            continue;
        }
        // Read an inline replacement string from a marked-content property
        // dictionary. Other font/resource dictionaries stay opaque.
        if b == b'<' {
            if i + 1 < n && data[i + 1] == b'<' {
                i += 2;
                let mut depth = 1usize;
                while i + 1 < n && depth > 0 {
                    if depth == 1 && data[i..].starts_with(b"/ActualText") {
                        i += b"/ActualText".len();
                        while i < n && data[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        let (text, next) = match data.get(i) {
                            Some(b'<') if data.get(i + 1) != Some(&b'<') => {
                                parse_pdf_hex_string(data, i + 1)
                            }
                            Some(b'(') => parse_pdf_literal_string(data, i + 1),
                            _ => continue,
                        };
                        tokens.push(PdfToken::ActualText(text));
                        i = next;
                        continue;
                    }
                    if data[i] == b'<' && data[i + 1] == b'<' {
                        depth += 1;
                        i += 2;
                    } else if data[i] == b'>' && data[i + 1] == b'>' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            let (s, next) = parse_pdf_hex_string(data, i + 1);
            tokens.push(PdfToken::Str(s));
            i = next;
            continue;
        }
        // Array `[ ... ]` (used by `TJ`)
        if b == b'[' {
            i += 1;
            let mut arr = Vec::new();
            while i < n {
                while i < n && data[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= n || data[i] == b']' {
                    i = (i + 1).min(n);
                    break;
                }
                match data[i] {
                    b'(' => {
                        let (s, next) = parse_pdf_literal_string(data, i + 1);
                        arr.push(PdfToken::Str(s));
                        i = next;
                    }
                    b'<' => {
                        let (s, next) = parse_pdf_hex_string(data, i + 1);
                        arr.push(PdfToken::Str(s));
                        i = next;
                    }
                    b'-' | b'+' | b'.' | b'0'..=b'9' => {
                        let start = i;
                        i += 1;
                        while i < n
                            && (data[i].is_ascii_digit() || matches!(data[i], b'.' | b'+' | b'-'))
                        {
                            i += 1;
                        }
                        if let Ok(num) = std::str::from_utf8(&data[start..i])
                            .unwrap_or("")
                            .parse::<f64>()
                        {
                            arr.push(PdfToken::Number(num));
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            tokens.push(PdfToken::Array(arr));
            continue;
        }
        // Name `/Font` -> skip operand
        if b == b'/' {
            i += 1;
            while i < n && !is_pdf_delim(data[i]) && !data[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        // Number
        if matches!(b, b'-' | b'+' | b'.' | b'0'..=b'9') {
            let start = i;
            i += 1;
            while i < n && (data[i].is_ascii_digit() || data[i] == b'.') {
                i += 1;
            }
            if let Ok(num) = std::str::from_utf8(&data[start..i])
                .unwrap_or("")
                .parse::<f64>()
            {
                tokens.push(PdfToken::Number(num));
            }
            continue;
        }
        // Quote operators `'` and `"`
        if b == b'\'' || b == b'"' {
            tokens.push(PdfToken::Operator((b as char).to_string()));
            i += 1;
            continue;
        }
        // Word / Operator (`BT`, `ET`, `Tj`, `TJ`, `Td`, `T*`, etc.)
        if b.is_ascii_alphabetic() || b == b'*' {
            let start = i;
            while i < n && !data[i].is_ascii_whitespace() && !is_pdf_delim(data[i]) {
                i += 1;
            }
            if let Ok(op) = std::str::from_utf8(&data[start..i]) {
                tokens.push(PdfToken::Operator(op.to_owned()));
            }
            continue;
        }
        i += 1;
    }
    tokens
}

fn is_pdf_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn parse_pdf_literal_string(data: &[u8], start: usize) -> (String, usize) {
    let mut bytes = Vec::new();
    let mut i = start;
    let mut depth = 1usize;
    let n = data.len();

    while i < n && depth > 0 {
        let b = data[i];
        if b == b'\\' {
            i += 1;
            if i >= n {
                break;
            }
            match data[i] {
                b'n' => {
                    bytes.push(b'\n');
                    i += 1;
                }
                b'r' => {
                    bytes.push(b'\r');
                    i += 1;
                }
                b't' => {
                    bytes.push(b'\t');
                    i += 1;
                }
                b'b' => {
                    bytes.push(0x08);
                    i += 1;
                }
                b'f' => {
                    bytes.push(0x0C);
                    i += 1;
                }
                b'(' | b')' | b'\\' => {
                    bytes.push(data[i]);
                    i += 1;
                }
                b'\r' => {
                    i += 1;
                    if i < n && data[i] == b'\n' {
                        i += 1;
                    }
                }
                b'\n' => {
                    i += 1;
                }
                b'0'..=b'7' => {
                    let mut val = u16::from(data[i] - b'0');
                    i += 1;
                    for _ in 0..2 {
                        if i < n && (b'0'..=b'7').contains(&data[i]) {
                            val = val * 8 + u16::from(data[i] - b'0');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    bytes.push((val & 0xFF) as u8);
                }
                other => {
                    bytes.push(other);
                    i += 1;
                }
            }
        } else if b == b'(' {
            depth += 1;
            bytes.push(b'(');
            i += 1;
        } else if b == b')' {
            depth -= 1;
            if depth > 0 {
                bytes.push(b')');
            }
            i += 1;
        } else {
            bytes.push(b);
            i += 1;
        }
    }
    (decode_pdf_bytes(&bytes), i)
}

fn parse_pdf_hex_string(data: &[u8], start: usize) -> (String, usize) {
    let mut hex = Vec::new();
    let mut i = start;
    let n = data.len();
    while i < n && data[i] != b'>' {
        if !data[i].is_ascii_whitespace() {
            hex.push(data[i]);
        }
        i += 1;
    }
    if i < n && data[i] == b'>' {
        i += 1;
    }
    if hex.len() % 2 == 1 {
        hex.push(b'0');
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for &[hi_b, lo_b] in hex.as_chunks::<2>().0 {
        if let (Some(hi), Some(lo)) = (hex_val(hi_b), hex_val(lo_b)) {
            bytes.push((hi << 4) | lo);
        }
    }
    (decode_pdf_bytes(&bytes), i)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_pdf_bytes(bytes: &[u8]) -> String {
    // Handle UTF-16BE BOM (`FE FF`) strings emitted by modern PDF generators.
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    #[test]
    fn reader_unicode_spans_replace_glyphs_once_and_end_before_the_next_line() {
        let pdf = b"%PDF-1.4\n1 0 obj\n<< >>\nstream\n\
            /Span << /ActualText <feff0043004a004b4e16754cd83dde80> >> BDC\n\
            BT 3 Tr 48 720 Td /U3 11 Tf <010203> Tj /U4 11 Tf <040506> Tj 0 Tr ET\nEMC\n\
            /Span << /ActualText (R\\303\\251sum\\303\\251) >> BDC BT /normal 11 Tf 48 702 Td <01> Tj ET EMC\n\
            BT 48 684 Td (Next line) Tj ET\nendstream\nendobj\n%%EOF";
        assert_eq!(
            extract_pdf_text_bytes(pdf).unwrap(),
            "CJK\u{4e16}\u{754c}\u{1f680}\nR\u{e9}sum\u{e9}\nNext line"
        );
    }

    fn build_two_page_test_pdf() -> Vec<u8> {
        // Page 1: uncompressed stream matching `ow-walkthrough`'s PDF 1.4 layout
        let page1_stream = concat!(
            "BT /F2 11.0 Tf 0 0 0 rg 72.00 720.00 Td (Walkthrough: \\(Deploy\\) Pipeline) Tj ET\n",
            "BT /F1 10.0 Tf 72.00 700.00 Td [(Open) -200 (Whisper) -200 (Q3) -200 (Launch)] TJ ET\n",
        );

        // Page 2: FlateDecode compressed stream with hex string and UTF-16BE string
        let page2_raw = concat!(
            "BT /F1 11.0 Tf 72.00 720.00 Td <4B756265726E657465732052756E626F6F6B> Tj ET\n",
            "BT /F1 11.0 Tf 72.00 700.00 Td <FEFF00430061006600E9> Tj ET\n",
        );
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(page2_raw.as_bytes()).unwrap();
        let page2_compressed = enc.finish().unwrap();

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
        pdf.extend_from_slice(
            format!(
                "1 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
                page1_stream.len(),
                page1_stream
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(
            format!(
                "2 0 obj\n<< /Filter /FlateDecode /Length {} >>\nstream\n",
                page2_compressed.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&page2_compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        // Image XObject should be ignored cleanly even though it is FlateDecode
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /XObject /Subtype /Image /Filter /FlateDecode /Length 4 >>\nstream\n\x00\x01\x02\x03\nendstream\nendobj\n%%EOF\n",
        );
        pdf
    }

    #[test]
    fn pdf_knowledge_extraction_handles_uncompressed_flatedecode_and_search_indexing() {
        assert!(SUPPORTED_KNOWLEDGE_EXTS.contains(&"pdf"));
        let tmp = tempfile::tempdir().expect("tempdir");
        let pdf_path = tmp.path().join("walkthrough.pdf");
        std::fs::write(&pdf_path, build_two_page_test_pdf()).expect("write pdf");

        let extracted = extract_document_text(&pdf_path).expect("extract pdf");
        assert!(
            extracted.contains("Walkthrough: (Deploy) Pipeline"),
            "got: {extracted}"
        );
        assert!(
            extracted.contains("Open Whisper Q3 Launch"),
            "got: {extracted}"
        );
        assert!(extracted.contains("Kubernetes Runbook"), "got: {extracted}");
        assert!(extracted.contains("Café"), "got: {extracted}");

        // End-to-end KnowledgeFolderIndex search & read_passage
        let index = KnowledgeFolderIndex::new(tmp.path());
        let hits = index.search("Kubernetes", 5).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].reference, "file:walkthrough.pdf");
        assert!(hits[0].excerpt.contains("Kubernetes Runbook"));

        let passage = index.read_passage("walkthrough.pdf", 400).expect("passage");
        assert!(passage.excerpt.contains("Walkthrough: (Deploy) Pipeline"));
    }
}
