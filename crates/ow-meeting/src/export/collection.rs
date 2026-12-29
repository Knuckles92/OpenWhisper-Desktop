//! Bulk export for Past Meetings. Render one meeting at a time and keep drafts
//! private until the user has had a chance to cancel the entire selection.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Local;
use ow_db::MeetingsRepository;
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempPath};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{ExportFormat, FORMAT_VERSION, export_json_from_store, export_markdown_with_options};
use super::{export_txt, resolve_title, sanitize_filename};
use crate::error::{MeetingError, MeetingResult};
use crate::state::{MeetingStateStore, editable_notes};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum CollectionMode {
    Combined,
    Separate,
    Zip,
}

#[derive(Clone, Copy, Debug)]
pub struct CollectionOptions {
    pub format: ExportFormat,
    pub mode: CollectionMode,
    pub include_transcript: bool,
    pub include_intelligence: bool,
}

impl CollectionOptions {
    /// Separate documents go directly into a user-selected directory.
    pub fn file_extension(self) -> Option<&'static str> {
        match self.mode {
            CollectionMode::Separate => None,
            CollectionMode::Zip => Some("zip"),
            CollectionMode::Combined => Some(self.format.extension()),
        }
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ExportProgress {
    pub done: usize,
    pub total: usize,
    pub title: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CollectionResult {
    pub path: String,
    pub exported: usize,
    pub skipped: usize,
}

/// The UI may have more than one export dialog. Scope cancellation to the
/// request that started it and retire its token even on picker or I/O errors.
#[derive(Default)]
pub struct ExportJobs(Mutex<HashMap<String, Arc<AtomicBool>>>);

pub struct ExportJob {
    jobs: Arc<ExportJobs>,
    id: String,
    meetings: Vec<String>,
    canceled: Arc<AtomicBool>,
}

impl ExportJobs {
    pub fn begin(self: &Arc<Self>, id: String, ids: Vec<String>) -> MeetingResult<ExportJob> {
        let mut seen = HashSet::new();
        if id.trim().is_empty() || id.len() > 128 {
            return Err(MeetingError::Validation("Invalid export request.".into()));
        }
        if ids.is_empty() || ids.iter().any(|s| s.trim().is_empty() || !seen.insert(s)) {
            return Err(MeetingError::Validation(
                "Select one or more different meetings.".into(),
            ));
        }
        let mut active = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if active.contains_key(&id) {
            return Err(MeetingError::Busy("Export already in progress.".into()));
        }
        let canceled = Arc::new(AtomicBool::new(false));
        active.insert(id.clone(), Arc::clone(&canceled));
        Ok(ExportJob {
            jobs: Arc::clone(self),
            id,
            meetings: ids,
            canceled,
        })
    }

    pub fn cancel(&self, id: &str) {
        if let Some(token) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
            token.store(true, Ordering::Release);
        }
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        self.jobs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

struct Document {
    title: String,
    stem: String,
    draft: TempPath,
}

fn file_stem(started_at: &str, title: &str) -> String {
    let stamp = super::local_time(started_at)
        .map(|t| t.format("%Y%m%d_%H%M%S").to_string())
        .unwrap_or_else(|| "unknown_date".to_owned());
    let slug = title.split_whitespace().collect::<Vec<_>>().join("-");
    let slug: String = slug
        .chars()
        .filter(|c| c.is_alphanumeric() || "-_.".contains(*c))
        .collect();
    let slug: String = slug
        .trim_matches(['-', '_', '.'])
        .chars()
        .take(60)
        .collect();
    let slug = slug.trim_end_matches(['-', '_', '.']);
    if slug.is_empty() {
        stamp
    } else {
        format!("{stamp}_{slug}")
    }
}

fn render_document(
    repo: &Arc<MeetingsRepository>,
    id: &str,
    dir: &Path,
    options: CollectionOptions,
) -> MeetingResult<Option<Document>> {
    // The local-only repository lookup also excludes paired-host records.
    let Some(row) = repo.get(id)? else {
        return Ok(None);
    };
    if matches!(
        row.status.to_ascii_lowercase().as_str(),
        "active" | "paused" | "ending"
    ) {
        return Ok(None);
    }
    let store = match MeetingStateStore::open_from_db(Arc::clone(repo), id) {
        Err(MeetingError::NotFound(_)) => return Ok(None),
        result => result?,
    };
    let mut state = store.snapshot();
    state.edited_notes = editable_notes(&row, &state.topic);
    let title = resolve_title(&state);
    let mut text = match options.format {
        ExportFormat::Markdown => export_markdown_with_options(
            &state,
            &store.segments(),
            options.include_transcript,
            options.include_intelligence,
        ),
        ExportFormat::Txt => export_txt(&state, &store.segments()),
        ExportFormat::Json => export_json_from_store(&store, &state, &row)?,
    };
    if options.mode == CollectionMode::Combined && options.format == ExportFormat::Markdown {
        text.truncate(text.trim_end().len());
    }
    let mut draft = NamedTempFile::new_in(dir)?;
    draft.write_all(text.as_bytes())?;
    Ok(Some(Document {
        stem: file_stem(&state.started_at, &title),
        title,
        draft: draft.into_temp_path(),
    }))
}

impl ExportJob {
    pub fn canceled(&self) -> bool {
        self.canceled.load(Ordering::Acquire)
    }

    /// False from the progress callback means the receiver has closed.
    pub fn run(
        self,
        repo: &Arc<MeetingsRepository>,
        options: CollectionOptions,
        destination: &Path,
        mut progress: impl FnMut(ExportProgress) -> bool,
    ) -> MeetingResult<Option<CollectionResult>> {
        let total = self.meetings.len();
        if self.canceled()
            || !progress(ExportProgress {
                done: 0,
                total,
                title: String::new(),
            })
        {
            return Ok(None);
        }
        let folder = if let Some(ext) = options.file_extension() {
            if !destination
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                return Err(MeetingError::Validation(format!("Choose a .{ext} file.")));
            }
            destination
                .parent()
                .ok_or_else(|| MeetingError::Validation("Choose a file.".into()))?
        } else {
            destination
        };
        // Keep the drafts on the destination volume for atomic publication.
        // Closing each draft also bounds file handles for large collections.
        let staging = tempfile::tempdir_in(folder)?;
        let mut docs = Vec::new();
        for (index, id) in self.meetings.iter().enumerate() {
            if self.canceled() {
                return Ok(None);
            }
            let title = if let Some(doc) = render_document(repo, id, staging.path(), options)? {
                let title = doc.title.clone();
                docs.push(doc);
                title
            } else {
                String::new()
            };
            if !progress(ExportProgress {
                done: index + 1,
                total,
                title,
            }) {
                return Ok(None);
            }
        }
        if self.canceled() {
            return Ok(None);
        }
        let exported = docs.len();
        if exported == 0 {
            return Err(MeetingError::Validation(
                "No selected past meetings remain available.".into(),
            ));
        }
        if options.mode == CollectionMode::Separate {
            let ext = if options.format == ExportFormat::Markdown {
                "markdown"
            } else {
                options.format.extension()
            };
            // Once publication starts it runs to completion, as in the Python worker.
            for doc in docs {
                publish_unique(folder, &doc.stem, ext, doc.draft)?;
            }
        } else {
            let mut file = NamedTempFile::new_in(staging.path())?;
            if options.mode == CollectionMode::Zip {
                let mut zip = ZipWriter::new(file.as_file_mut());
                let opts =
                    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
                for (index, doc) in docs.iter().enumerate() {
                    if self.canceled() {
                        return Ok(None);
                    }
                    let name = format!(
                        "{:03}_{}.{}",
                        index + 1,
                        sanitize_filename(&doc.title),
                        options.format.extension()
                    );
                    zip.start_file(name, opts)
                        .map_err(|e| MeetingError::Export(e.to_string()))?;
                    io::copy(&mut File::open(&doc.draft)?, &mut zip)?;
                }
                zip.finish()
                    .map_err(|e| MeetingError::Export(e.to_string()))?;
            } else {
                let mut output = BufWriter::new(&mut file);
                combine(&mut output, &docs, options.format, self.canceled.as_ref())?;
                output.flush()?;
            }
            if self.canceled() {
                return Ok(None);
            }
            file.persist(destination).map_err(|e| e.error)?;
        }
        Ok(Some(CollectionResult {
            path: destination.display().to_string(),
            exported,
            skipped: total - exported,
        }))
    }
}

fn publish_unique(folder: &Path, stem: &str, ext: &str, mut draft: TempPath) -> io::Result<()> {
    let mut candidate = folder.join(format!("{stem}.{ext}"));
    let mut suffix = 2;
    loop {
        match draft.persist_noclobber(&candidate) {
            Ok(()) => return Ok(()),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                draft = err.path;
                candidate = folder.join(format!("{stem}-{suffix}.{ext}"));
                suffix += 1;
            }
            Err(err) => return Err(err.error),
        }
    }
}

fn combine(
    out: &mut impl Write,
    docs: &[Document],
    format: ExportFormat,
    canceled: &AtomicBool,
) -> io::Result<()> {
    let now = Local::now();
    let (separator, end) = match format {
        ExportFormat::Markdown => {
            write!(
                out,
                "# Past Meetings Export\n\n{} meeting(s) · exported {}\n\n---\n\n",
                docs.len(),
                now.format("%Y-%m-%d %H:%M")
            )?;
            ("\n\n---\n\n", "\n")
        }
        ExportFormat::Txt => (
            "\n\n============================================================\n\n",
            "",
        ),
        ExportFormat::Json => {
            write!(
                out,
                "{{\n  \"format_version\": {FORMAT_VERSION},\n  \"exported_at\": \"{}\",\n  \"meetings\": [\n",
                now.format("%Y-%m-%dT%H:%M:%S")
            )?;
            (",\n", "\n  ]\n}")
        }
    };
    for (index, doc) in docs.iter().enumerate() {
        if canceled.load(Ordering::Acquire) {
            return Ok(());
        }
        if index > 0 {
            out.write_all(separator.as_bytes())?;
        }
        let mut src = File::open(&doc.draft)?;
        if format == ExportFormat::Json {
            for (i, line) in BufReader::new(src).lines().enumerate() {
                if i > 0 {
                    out.write_all(b"\n")?;
                }
                write!(out, "    {}", line?)?;
            }
        } else {
            io::copy(&mut src, out)?;
        }
    }
    out.write_all(end.as_bytes())
}

#[cfg(test)]
mod tests;
