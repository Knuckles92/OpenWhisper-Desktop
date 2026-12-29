//! Finished Walkthroughs use Python's flat files/ bundle. Only the paired
//! computer's own folder is visible, including on updates and deletes.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub use crate::host_folders::HostFolders as CaptureFolders;
use crate::host_folders::{Kind, ensure_owned};
use serde_json::{Value, json};

use crate::records::{
    ManualRecordPayload, RECORD_MANIFEST_FILE, RecordKindAdapter, RecordKindSummary, plain_path,
    regular_file, require_owner, safe_name, safe_record_id,
};
use crate::{ManualRecordSync, PairedDevice, RemoteError};

const MANIFEST: &str = "walkthrough.json";
const MAX_FILES: usize = 2000;
const MAX_MANIFEST: u64 = 8 * 1024 * 1024;

type Result<T> = std::result::Result<T, RemoteError>;
type Files = BTreeMap<String, PathBuf>;

fn invalid(message: &str) -> RemoteError {
    RemoteError::InvalidInput(message.into())
}

fn ordinary_dir(path: &Path) -> bool {
    plain_path(path, true) && path.parent().is_some_and(|p| plain_path(p, true))
}

fn manifest(folder: &Path) -> Result<Value> {
    let path = folder.join(MANIFEST);
    if !ordinary_dir(folder) || !regular_file(&path) {
        return Err(invalid("Missing walkthrough.json."));
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)?
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid("walkthrough.json is too large."));
    }
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("walkthrough.json must be a JSON object."))
}

fn allowed(filename: &str) -> bool {
    let name = filename.to_ascii_lowercase();
    !matches!(
        name.as_str(),
        "draft.json" | "owner.json" | "walkthrough_meta.json"
    ) && name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| matches!(ext, "json" | "png" | "pdf" | "docx" | "md"))
        && !name.contains('/')
        && safe_name(filename).is_ok()
}

fn assets(folder: &Path) -> Result<Files> {
    let mut files = Files::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if let Some(name) = path.file_name().and_then(|s| s.to_str())
            && allowed(name)
            && regular_file(&path)
        {
            files.insert(format!("files/{name}"), path);
        }
    }
    if !files.contains_key("files/walkthrough.json") || files.len() > MAX_FILES {
        return Err(invalid("Invalid Walkthrough file list."));
    }
    Ok(files)
}

fn sizes(files: &Files) -> Result<BTreeMap<String, u64>> {
    files
        .iter()
        .map(|(name, path)| Ok((name.clone(), path.metadata()?.len())))
        .collect()
}

fn metadata(folder: &Path, id: &str, doc: &Value) -> Value {
    let sections = doc["sections"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let count = sections
        .iter()
        .filter(|s| s["shot"].as_str().is_some_and(|v| !v.is_empty()))
        .count();
    let mut preview = String::new();
    for section in sections {
        let text = section["text"].as_str().unwrap_or_default().trim();
        if text.is_empty() {
            continue;
        }
        if !preview.is_empty() {
            preview.push(' ');
        }
        preview.extend(text.chars().take(300 - preview.chars().count()));
        if preview.chars().count() >= 300 {
            break;
        }
    }
    let written =
        regular_file(&folder.join("write-up.md")) && regular_file(&folder.join("write-up.pdf"));
    let md = folder.join(if written {
        "write-up.md"
    } else {
        "walkthrough.md"
    });
    let mut bytes = Vec::new();
    if regular_file(&md)
        && let Ok(file) = fs::File::open(&md)
    {
        let _ = file.take(8192).read_to_end(&mut bytes);
    }
    let title: String = String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .and_then(|s| s.strip_prefix("# "))
        .unwrap_or_default()
        .trim()
        .chars()
        .take(160)
        .collect();
    let started = doc["started_at"].as_str().unwrap_or_default();
    json!({"id":id, "started_at":started, "timestamp":if started.is_empty() {id} else {started},
        "duration_s":doc["duration_s"].as_f64().unwrap_or_default(),
        "number":doc["number"].as_u64().filter(|n| *n > 0), "written_up":written,
        "shot_count":count,"title":title,"preview":preview})
}

fn bundle(folder: &Path, id: &str) -> Result<(Value, Files)> {
    safe_record_id(id)?;
    let doc = manifest(folder)?;
    let files = assets(folder)?;
    let record = json!({"kind":"walkthrough","format":1,"update":false,"id":id,
        "metadata":metadata(folder,id,&doc),"files":sizes(&files)?});
    Ok((record, files))
}

impl ManualRecordSync {
    /// Build a copy from the finished folder, excluding draft audio and the Rust UI cache.
    pub fn prepare_walkthrough(&self, root: &Path, id: &str) -> Result<ManualRecordPayload> {
        let folder = root.join(safe_record_id(id)?);
        if folder.join("draft.json").try_exists()? {
            return Err(invalid("Finish the Walkthrough before sharing it."));
        }
        let (record, files) = bundle(&folder, id)?;
        self.prepare_file_upload("walkthrough", id, record, files, false)
    }
}

pub(crate) struct WalkthroughRecords {
    folders: Box<dyn Fn() -> CaptureFolders + Send + Sync>,
}

impl WalkthroughRecords {
    pub(crate) fn new(folders: impl Fn() -> CaptureFolders + Send + Sync + 'static) -> Self {
        Self {
            folders: Box::new(folders),
        }
    }

    fn existing(&self, owner: &str, id: &str) -> Option<PathBuf> {
        (self.folders)().existing(owner, Kind::Walkthrough, id)
    }

    fn records(&self, owner: &str) -> BTreeMap<String, PathBuf> {
        (self.folders)().records(owner, Kind::Walkthrough)
    }
}

fn validated_files(record: &Value, staged: &Path, previous: Option<&Path>) -> Result<Files> {
    let declared = record["files"]
        .as_object()
        .filter(|files| files.len() <= MAX_FILES && files.contains_key("files/walkthrough.json"))
        .ok_or_else(|| invalid("Invalid Walkthrough file list."))?;
    let staged = staged.join("files");
    if staged.try_exists()? && !ordinary_dir(&staged) {
        return Err(invalid("Invalid Walkthrough staging folder."));
    }
    let mut files = Files::new();
    let mut seen = BTreeSet::new();
    for (name, size) in declared {
        let filename = name
            .strip_prefix("files/")
            .filter(|s| allowed(s))
            .ok_or_else(|| invalid("Invalid Walkthrough asset name or type."))?;
        if !seen.insert(filename.to_ascii_lowercase()) {
            return Err(invalid("Duplicate Walkthrough filename."));
        }
        let mut source = staged.join(filename);
        if !source.try_exists()?
            && let Some(old) = previous
        {
            source = old.join(filename);
        }
        if !regular_file(&source) || size.as_u64() != Some(source.metadata()?.len()) {
            return Err(invalid("A Walkthrough file is missing or the wrong size."));
        }
        files.insert(filename.to_owned(), source);
    }
    Ok(files)
}

impl RecordKindAdapter for WalkthroughRecords {
    fn destination(&self, owner: &str, id: &str) -> Result<Option<PathBuf>> {
        (self.folders)()
            .destination(owner, Kind::Walkthrough, id)
            .map(Some)
    }

    fn import_record(
        &self,
        id: &str,
        staged: &Path,
        record: &Value,
        owner: &PairedDevice,
    ) -> Result<Value> {
        safe_record_id(id)?;
        require_owner(&owner.id)?;
        if record["kind"] != "walkthrough" || record["id"] != id {
            return Err(invalid("The Walkthrough does not match this record."));
        }
        let dest = (self.folders)().destination(&owner.id, Kind::Walkthrough, id)?;
        let parent = dest
            .parent()
            .ok_or_else(|| invalid("Missing Walkthrough folder."))?;
        let exists = dest.try_exists()?;
        let update = record["update"] == true;
        if update && !exists {
            return Err(RemoteError::NotFound(
                "Send the complete Walkthrough first.".into(),
            ));
        }
        let files = validated_files(record, staged, update.then_some(dest.as_path()))?;
        ensure_owned(parent, &owner.id, &owner.name)?;
        let temp = tempfile::Builder::new()
            .prefix(".walkthrough-")
            .tempdir_in(parent)?;
        let fresh = temp.path().join("new");
        fs::create_dir(&fresh)?;
        for (name, source) in &files {
            let target = fresh.join(name);
            if fs::hard_link(source, &target).is_err() {
                fs::copy(source, target)?;
            }
        }
        manifest(&fresh)?;
        let old = temp.path().join("old");
        if exists {
            fs::rename(&dest, &old)?;
        }
        if let Err(err) = fs::rename(&fresh, &dest) {
            if exists && fs::rename(&old, &dest).is_err() {
                // Preserve the last good copy even if another process locked the destination.
                let _ = temp.keep();
            }
            return Err(err.into());
        }
        Ok(json!({"files":files.len()}))
    }

    fn list(&self, owner: &str, query: &str, limit: usize) -> Vec<Value> {
        let needle = query.trim().to_lowercase();
        let mut results: Vec<_> = self
            .records(owner)
            .into_iter()
            .filter_map(|(id, path)| {
                let mut meta = metadata(&path, &id, &manifest(&path).ok()?);
                if !needle.is_empty()
                    && !["id", "started_at", "title", "preview"].iter().any(|key| {
                        meta[*key]
                            .as_str()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(&needle)
                    })
                {
                    return None;
                }
                let files = sizes(&assets(&path).ok()?).ok()?;
                meta["bytes"] = json!(files.values().sum::<u64>());
                meta["file_count"] = json!(files.len());
                Some(meta)
            })
            .collect();
        results.sort_by(|a, b| {
            b["timestamp"]
                .as_str()
                .cmp(&a["timestamp"].as_str())
                .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
        });
        results.truncate(limit);
        results
    }

    fn export_record(&self, owner: &str, id: &str, dir: &Path) -> Result<Files> {
        let folder = self
            .existing(owner, id)
            .ok_or_else(|| RemoteError::NotFound("No such Walkthrough.".into()))?;
        let (record, mut files) = bundle(&folder, id)?;
        let path = dir.join(RECORD_MANIFEST_FILE);
        fs::write(&path, serde_json::to_vec(&record)?)?;
        files.insert(RECORD_MANIFEST_FILE.into(), path);
        Ok(files)
    }

    fn stored_files(&self, owner: &str, id: &str) -> Value {
        let files = self
            .existing(owner, id)
            .and_then(|p| assets(&p).ok())
            .and_then(|f| sizes(&f).ok());
        json!(files.unwrap_or_default())
    }

    fn remove(&self, owner: &str, id: &str) -> bool {
        self.existing(owner, id)
            .is_some_and(|path| fs::remove_dir_all(path).is_ok())
    }

    fn delete_all(&self, owner: &str) -> usize {
        self.records(owner)
            .values()
            .filter(|path| fs::remove_dir_all(path).is_ok())
            .count()
    }

    fn summary(&self, owner: &str) -> RecordKindSummary {
        let records = self.records(owner);
        let bytes = records
            .values()
            .filter_map(|p| assets(p).ok())
            .flatten()
            .filter_map(|(_, p)| p.metadata().ok())
            .map(|m| m.len())
            .sum();
        RecordKindSummary {
            count: records.len(),
            bytes,
        }
    }

    fn owns(&self, owner: &str, id: &str) -> bool {
        self.existing(owner, id).is_some()
    }

    fn owners(&self) -> Vec<String> {
        (self.folders)().owners(Kind::Walkthrough)
    }
}
