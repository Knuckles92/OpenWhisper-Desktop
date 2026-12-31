//! An export is a snapshot. Changing a filter, rotating a log, or a new
//! exception after review cannot change the text that will be copied.
use super::{
    Kind, KnownNames, LogFilter, export_records,
    privacy::{self, Span},
    retained,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const PREVIEW_LIMIT: usize = 400_000;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ReviewOptions {
    pub hidden: Vec<Kind>,
    pub words: Vec<String>,
    pub marked_only: bool,
}
impl Default for ReviewOptions {
    fn default() -> Self {
        Self {
            hidden: Kind::ALL.to_vec(),
            words: Vec::new(),
            marked_only: true,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Preview {
    pub id: u64,
    pub counts: BTreeMap<Kind, usize>,
    pub options: ReviewOptions,
    pub text: String,
    pub marks: Vec<Mark>,
    pub shown: usize,
    pub total: usize,
    pub bytes: usize,
    pub truncated: bool,
}

/// JavaScript indexes strings in UTF-16 code units.
#[derive(Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

pub struct LogReview {
    records: Vec<Vec<u8>>,
    detected: Vec<Vec<Span>>,
    extra: Option<Vec<Vec<Span>>>,
    options: ReviewOptions,
    pub suggested: String,
}

fn suggested(filter: &LogFilter) -> String {
    if filter.crash {
        return "openwhisper-crash-log.txt".into();
    }
    let mut dates: Vec<_> = filter
        .days
        .iter()
        .chain([&filter.day])
        .filter(|s| s.len() == 10 && s.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        .collect();
    dates.sort();
    let range = match (dates.first(), dates.last()) {
        (Some(a), Some(b)) if a != b => format!("{a}_to_{b}"),
        (Some(a), _) => a.to_string(),
        _ => "all".into(),
    };
    format!("openwhisper-logs-{range}.txt")
}

impl LogReview {
    pub fn open(
        path: &Path,
        filter: &LogFilter,
        include_crash: bool,
        names: KnownNames,
    ) -> Result<Self, String> {
        let records = export_records(path, filter, include_crash)?;
        let detected = privacy::scan(&records, names)?;
        Ok(Self {
            records,
            detected,
            extra: None,
            options: ReviewOptions::default(),
            suggested: suggested(filter),
        })
    }

    fn spans(&self) -> &[Vec<Span>] {
        self.extra.as_deref().unwrap_or(&self.detected)
    }

    pub fn change(&mut self, mut options: ReviewOptions) -> Result<(), String> {
        let mut words = vec![];
        for word in &options.words {
            let word = word.trim();
            if !word.is_empty() && !words.iter().any(|w| w == word) {
                words.push(word.to_owned());
            }
        }
        if self.options.words != words {
            self.extra = if words.is_empty() {
                None
            } else {
                let spans = privacy::with_words(&self.records, &self.detected, &words)?;
                // Don't retain a typo in the list as if it were protecting a word.
                if words.len() > self.options.words.len() {
                    let last = words.last().expect("a new word was added").to_lowercase();
                    if !spans.iter().zip(&self.records).any(|(matches, text)| {
                        matches.iter().any(|s| {
                            s.kind == Kind::Custom
                                && privacy::searchable(&text[s.start..s.end]).to_lowercase() == last
                        })
                    }) {
                        return Err("That text isn't in this file.".into());
                    }
                    options.hidden.push(Kind::Custom);
                }
                Some(spans)
            };
        }
        options.hidden.sort_unstable();
        options.hidden.dedup();
        options.words = words;
        self.options = options;
        Ok(())
    }

    fn value<'a>(&self, raw: &'a [u8], span: Span) -> &'a [u8] {
        if self.options.hidden.contains(&span.kind) {
            span.kind.replacement().as_bytes()
        } else {
            &raw[span.start..span.end]
        }
    }

    pub fn output(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.records.iter().map(Vec::len).sum());
        for (raw, spans) in self.records.iter().zip(self.spans()) {
            let mut cursor = 0;
            for s in spans {
                out.extend_from_slice(&raw[cursor..s.start]);
                out.extend_from_slice(self.value(raw, *s));
                cursor = s.end;
            }
            out.extend_from_slice(&raw[cursor..]);
        }
        out
    }

    pub fn preview(&mut self, id: u64) -> Preview {
        let mut counts = BTreeMap::new();
        let mut bytes = 0;
        let mut marked = 0;
        for (raw, spans) in self.records.iter().zip(self.spans()) {
            marked += usize::from(!spans.is_empty());
            bytes += raw.len();
            for s in spans {
                *counts.entry(s.kind).or_default() += 1;
                bytes = bytes - (s.end - s.start) + self.value(raw, *s).len();
            }
        }
        if counts.is_empty() {
            self.options.marked_only = false;
        }
        let only = self.options.marked_only;
        let total = if only { marked } else { self.records.len() };
        let mut shown = 0;
        let mut pieces = Vec::new();
        let mut size = 0;
        let mut clipped = false;
        // Work backwards so a huge traceback only needs its tail rendered.
        let mut push = |data: &[u8], kind: Option<Kind>| {
            if data.is_empty() {
                return true;
            }
            let available = PREVIEW_LIMIT - size;
            let from = data.len().saturating_sub(available);
            clipped |= from > 0;
            let mut from = from;
            while from > 0 && from < data.len() && data[from] & 0xc0 == 0x80 {
                from += 1;
            }
            if from < data.len() {
                pieces.push((String::from_utf8_lossy(&data[from..]).into_owned(), kind));
            }
            size += data.len() - from;
            size < PREVIEW_LIMIT && !clipped
        };
        'entries: for (raw, spans) in self.records.iter().zip(self.spans()).rev() {
            if only && spans.is_empty() {
                continue;
            }
            shown += 1;
            let mut end = raw.len();
            for s in spans.iter().rev() {
                if !push(&raw[s.end..end], None) || !push(self.value(raw, *s), Some(s.kind)) {
                    break 'entries;
                }
                end = s.start;
            }
            if !push(&raw[..end], None) {
                break;
            }
        }
        let mut text = String::with_capacity(size);
        let mut offset = 0;
        let mut marks = vec![];
        for (content, kind) in pieces.into_iter().rev() {
            text.push_str(&content);
            let start = offset;
            offset += content.encode_utf16().count();
            if let Some(kind) = kind {
                marks.push(Mark {
                    start,
                    end: offset,
                    kind,
                });
            }
        }
        Preview {
            id,
            counts,
            text,
            marks,
            options: self.options.clone(),
            bytes,
            total,
            shown,
            truncated: clipped || shown < total,
        }
    }
}

/// The main window owns one review. A stale IPC reply can neither commit
/// an older choice nor close a newly opened snapshot.
#[derive(Default)]
pub struct ReviewStore {
    id: u64,
    current: Option<LogReview>,
}

impl ReviewStore {
    pub fn begin(&mut self, mut review: LogReview) -> Preview {
        self.id += 1;
        let preview = review.preview(self.id);
        self.current = Some(review);
        preview
    }
    fn check(&mut self, id: u64) -> Result<&mut LogReview, String> {
        self.current
            .as_mut()
            .filter(|_| id == self.id)
            .ok_or_else(|| "This preview has changed. Review the export again.".into())
    }
    pub fn update(&mut self, id: u64, options: ReviewOptions) -> Result<Preview, String> {
        let next = self.id + 1;
        let review = self.check(id)?;
        review.change(options)?;
        let preview = review.preview(next);
        self.id = next;
        Ok(preview)
    }
    pub fn reviewed(&mut self, id: u64) -> Result<(String, Vec<u8>), String> {
        let review = self.check(id)?;
        Ok((review.suggested.clone(), review.output()))
    }
    pub fn close(&mut self, id: u64) {
        if id == self.id {
            self.current = None;
        }
    }
}

/// Write only to a path chosen by the system save dialog. Check hard links
/// too, and replace atomically so a failed write leaves any older copy intact.
pub fn save_review(log: &Path, destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut protected = retained(log);
    protected.extend([
        log.with_extension("crash.log"),
        log.with_file_name("crash.log"),
    ]);
    for file in protected {
        if file == destination || same_file::is_same_file(&file, destination).unwrap_or(false) {
            return Err("That is one of RustyWhisper's own log files. Choose another name.".into());
        }
    }
    crate::export::save_file(destination, bytes)
}
