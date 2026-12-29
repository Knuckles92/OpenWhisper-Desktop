//! Paired computers' records kept as files: `<root>/<owner>/<record>/record.json` and the
//! record's other files beside it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ow_core::host_records::{HostIndexChange, HostedFile, HostedKey, HostedKind};
use serde_json::{Value, json};

use crate::RemoteError;
use crate::host_folders::{HostFolders, Kind, Resolver, ensure_owned};
use crate::pairing::PairedDevice;
use crate::records::{
    RECORD_MANIFEST_FILE, RecordKindAdapter, RecordKindSummary, plain_path, regular_file, safe_name,
};
use std::sync::Arc;

pub(crate) type Index = Arc<dyn Fn(HostIndexChange) -> Result<(), RemoteError> + Send + Sync>;

/// One kind of record on disk.
pub struct FileRecordKind {
    folders: Resolver,
    kind: Kind,
    index: Option<Index>,
}

impl FileRecordKind {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self::with_folders(
            Arc::new(move || HostFolders::new(root.clone())),
            Kind::Dictation,
            None,
        )
    }

    pub(crate) fn with_folders(folders: Resolver, kind: Kind, index: Option<Index>) -> Self {
        Self {
            folders,
            kind,
            index,
        }
    }

    fn key(&self, owner: &str, record: &str) -> HostedKey {
        let kind = match self.kind {
            Kind::Dictation => HostedKind::Dictation,
            Kind::Meeting => HostedKind::Meeting,
            Kind::Walkthrough => unreachable!("walkthroughs use a separate adapter"),
        };
        HostedKey {
            kind,
            owner: owner.to_owned(),
            record: record.to_owned(),
        }
    }

    fn remove_folder(&self, owner: &str, folder: &Path) -> Result<(), RemoteError> {
        let Some(index) = &self.index else {
            return fs::remove_dir_all(folder).map_err(Into::into);
        };
        let record = folder
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| RemoteError::InvalidInput("Missing record ID.".into()))?;
        let temp = tempfile::Builder::new()
            .prefix(".remove-")
            .tempdir_in(folder.parent().expect("record directory has a parent"))?;
        let old = temp.path().join("old");
        fs::rename(folder, &old)?;
        if let Err(err) = index(HostIndexChange::Removed(self.key(owner, record))) {
            if fs::rename(&old, folder).is_err() {
                let _ = temp.keep();
            }
            return Err(err);
        }
        Ok(())
    }

    fn existing(&self, owner: &str, record: &str) -> Option<PathBuf> {
        (self.folders)().existing(owner, self.kind, record)
    }

    fn records(&self, owner: &str) -> Vec<PathBuf> {
        (self.folders)()
            .records(owner, self.kind)
            .into_values()
            .collect()
    }
}

/// Files under `dir` by their `/`-separated names.
fn files_in(dir: &Path) -> std::io::Result<BTreeMap<String, PathBuf>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if plain_path(&path, true) {
                walk(root, &path, out)?;
            } else if regular_file(&path)
                && let Ok(name) = path.strip_prefix(root)
            {
                out.insert(name.to_string_lossy().replace('\\', "/"), path.clone());
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

pub(crate) fn folder_bytes(dir: &Path) -> u64 {
    files_in(dir)
        .unwrap_or_default()
        .values()
        .filter_map(|p| p.metadata().ok())
        .map(|m| m.len())
        .sum()
}

fn manifest(folder: &Path) -> Option<Value> {
    let raw = fs::read(folder.join(RECORD_MANIFEST_FILE)).ok()?;
    serde_json::from_slice(&raw).ok()
}

// Python lists lightweight summaries, even when the export is a full bundle.
fn summary_item(folder: &Path) -> Option<Value> {
    let mut doc = manifest(folder)?;
    if let Some(mut entry) = doc["entry"].as_object().cloned() {
        if let Some(ext) = doc["entry_ext"].as_object() {
            for key in ["language", "entry_kind", "cleanup_level", "cleaned_text"] {
                if let Some(value) = ext.get(key) {
                    entry.insert(key.into(), value.clone());
                }
            }
        }
        let size = doc["audio"]
            .as_str()
            .and_then(|name| safe_name(name).ok())
            .map(|name| folder.join(name))
            .filter(|p| regular_file(p))
            .and_then(|p| p.metadata().ok())
            .map(|m| m.len());
        entry.insert("has_audio".into(), json!(size.is_some()));
        entry.insert("audio_bytes".into(), json!(size.unwrap_or_default()));
        return Some(Value::Object(entry));
    }
    if doc["session"].is_object() {
        let row = &mut doc["session"];
        let mut item = json!({});
        for key in [
            "id",
            "title",
            "status",
            "started_at",
            "ended_at",
            "paused_total_s",
            "cloud_enabled",
            "asr_model",
        ] {
            item[key] = row[key].take();
        }
        let state = row["state_json"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_default();
        item["state_json"] = json!(
            json!({"title":state["title"].as_str().unwrap_or_default(),
            "topic":{"current":state["topic"]["current"].as_str().unwrap_or_default()},
            "finalization":state["finalization"]})
            .to_string()
        );
        item["content_summary"] = json!({});
        return Some(item);
    }
    Some(doc)
}

// An update from Python only includes changed files. Reuse explicitly
// declared unchanged files from this same owner's last committed copy.
fn complete_meeting(record: &Value, folder: &Path, fresh: &Path) -> Result<(), RemoteError> {
    let update = record["update"] == true;
    if update && !regular_file(&folder.join(RECORD_MANIFEST_FILE)) {
        return Err(RemoteError::NotFound(
            "Send the whole meeting first.".into(),
        ));
    }
    let declared = record["files"]
        .as_object()
        .ok_or_else(|| RemoteError::InvalidInput("Missing meeting file list.".into()))?;
    for (name, size) in declared {
        let name = safe_name(name)?;
        if !name.starts_with("audio/") || name.matches('/').count() != 1 {
            return Err(RemoteError::InvalidInput("Invalid meeting file.".into()));
        }
        let dest = fresh.join(&name);
        if !dest.exists() && update {
            let old = folder.join(&name);
            if plain_path(&folder.join("audio"), true) && regular_file(&old) {
                fs::create_dir_all(fresh.join("audio"))?;
                if fs::hard_link(&old, &dest).is_err() {
                    fs::copy(old, &dest)?;
                }
            }
        }
        if !regular_file(&dest) || size.as_u64() != Some(dest.metadata()?.len()) {
            return Err(RemoteError::InvalidInput(
                "A meeting file is missing or has the wrong size.".into(),
            ));
        }
        if name.to_ascii_lowercase().ends_with(".png") {
            use ow_core::meeting_screenshots::{HEADER_BYTES, MeetingScreenshot, valid_header};
            use std::io::Read;
            let mut header = [0; HEADER_BYTES];
            if MeetingScreenshot::from_member(&name).is_none()
                || fs::File::open(&dest)?.read_exact(&mut header).is_err()
                || !valid_header(&header, dest.metadata()?.len())
            {
                return Err(RemoteError::InvalidInput(
                    "Invalid meeting screenshot.".into(),
                ));
            }
        }
    }
    Ok(())
}

impl RecordKindAdapter for FileRecordKind {
    fn destination(&self, owner: &str, id: &str) -> Result<Option<PathBuf>, RemoteError> {
        (self.folders)().destination(owner, self.kind, id).map(Some)
    }

    fn import_record(
        &self,
        record_id: &str,
        staged_files_dir: &Path,
        manifest: &Value,
        owner: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        for row in [manifest, &manifest["entry"], &manifest["session"]] {
            if row.get("id").is_some_and(|id| id != record_id) {
                return Err(RemoteError::InvalidInput(
                    "The uploaded record id does not match.".into(),
                ));
            }
        }
        let mut record = manifest.clone();
        if let Some(fields) = record.as_object_mut() {
            fields.entry("id").or_insert_with(|| json!(record_id));
            fields.insert("origin_device_id".to_owned(), json!(owner.id));
            fields.insert("origin_device_name".to_owned(), json!(owner.name));
        }
        let folder = (self.folders)().destination(&owner.id, self.kind, record_id)?;
        let parent = folder
            .parent()
            .ok_or_else(|| RemoteError::InvalidInput("Invalid record folder.".into()))?;
        ensure_owned(parent, &owner.id, &owner.name)?;
        // Use private, unique workspaces next to the destination. Never remove
        // unrelated folders when the user chooses a new storage location.
        let temp = tempfile::Builder::new()
            .prefix(".transfer-")
            .tempdir_in(parent)?;
        let fresh = temp.path().join("new");
        let old = temp.path().join("old");
        fs::create_dir(&fresh)?;
        for (name, from) in files_in(staged_files_dir)? {
            if self.kind == Kind::Meeting
                && name.to_ascii_lowercase().ends_with(".png")
                && !record["session"].is_object()
            {
                return Err(RemoteError::InvalidInput(
                    "Missing screenshot owner.".into(),
                ));
            }
            if record["session"].is_object()
                && name != RECORD_MANIFEST_FILE
                && record["files"].get(&name).is_none()
            {
                return Err(RemoteError::InvalidInput("Undeclared meeting file.".into()));
            }
            let to = fresh.join(&name);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir)?;
            }
            // Staging may be on another drive when the records folder was moved.
            if fs::rename(&from, &to).is_err() {
                fs::copy(&from, &to)?;
            }
        }
        if record["session"].is_object() {
            complete_meeting(&record, &folder, &fresh)?;
            record["update"] = Value::Bool(false);
        }
        fs::write(
            fresh.join(RECORD_MANIFEST_FILE),
            serde_json::to_vec(&record)?,
        )?;
        if folder.exists() {
            fs::rename(&folder, &old)?;
        }
        if let Err(err) = fs::rename(&fresh, &folder) {
            if old.exists() && fs::rename(&old, &folder).is_err() {
                let _ = temp.keep();
            }
            return Err(err.into());
        }
        if let Some(index) = &self.index
            && let Err(err) = index(HostIndexChange::Stored(HostedFile {
                key: self.key(&owner.id, record_id),
                manifest: folder.join(RECORD_MANIFEST_FILE),
            }))
        {
            // A failed transaction must leave the previous bundle readable.
            if fs::rename(&folder, &fresh).is_err()
                || (old.exists() && fs::rename(&old, &folder).is_err())
            {
                let _ = temp.keep();
            }
            return Err(err);
        }
        Ok(json!({ "record_id": record_id }))
    }

    fn list(&self, owner_id: &str, query: &str, limit: usize) -> Vec<Value> {
        let wanted = query.trim().to_lowercase();
        let mut rows: Vec<_> = self
            .records(owner_id)
            .iter()
            .filter_map(|folder| summary_item(folder))
            .filter(|r| wanted.is_empty() || r.to_string().to_lowercase().contains(&wanted))
            .collect();
        rows.sort_by(|a, b| {
            crate::records::record_timestamp(b).cmp(crate::records::record_timestamp(a))
        });
        rows.truncate(limit);
        rows
    }

    fn export_record(
        &self,
        owner_id: &str,
        record_id: &str,
        _dest_dir: &Path,
    ) -> Result<BTreeMap<String, PathBuf>, RemoteError> {
        let folder = self
            .existing(owner_id, record_id)
            .ok_or_else(|| RemoteError::NotFound("No such record.".to_owned()))?;
        Ok(files_in(&folder)?)
    }

    fn stored_files(&self, owner_id: &str, record_id: &str) -> Value {
        let Some(folder) = self.existing(owner_id, record_id) else {
            return json!({});
        };
        let sizes: BTreeMap<_, _> = files_in(&folder)
            .unwrap_or_default()
            .into_iter()
            .filter(|(name, _)| name != RECORD_MANIFEST_FILE)
            .filter_map(|(name, path)| Some((name, path.metadata().ok()?.len())))
            .collect();
        json!(sizes)
    }

    fn remove(&self, owner_id: &str, record_id: &str) -> bool {
        self.existing(owner_id, record_id)
            .is_some_and(|folder| self.remove_folder(owner_id, &folder).is_ok())
    }

    fn delete_all(&self, owner_id: &str) -> usize {
        self.records(owner_id)
            .into_iter()
            .filter(|folder| self.remove_folder(owner_id, folder).is_ok())
            .count()
    }

    fn summary(&self, owner_id: &str) -> RecordKindSummary {
        let records = self.records(owner_id);
        RecordKindSummary {
            count: records.len(),
            bytes: records.iter().map(|r| folder_bytes(r)).sum(),
        }
    }

    fn owns(&self, owner_id: &str, record_id: &str) -> bool {
        self.existing(owner_id, record_id).is_some()
    }

    fn owners(&self) -> Vec<String> {
        (self.folders)().owners(self.kind)
    }
}

#[cfg(test)]
mod screenshot_tests {
    use super::*;

    #[test]
    fn refusing_unrelated_or_invalid_meeting_images_preserves_the_saved_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let existing = tmp.path().join("existing");
        let fresh = tmp.path().join("incoming");
        fs::create_dir_all(fresh.join("audio")).unwrap();
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("record.json"), "{}").unwrap();
        let id = "a".repeat(32);
        for file in [
            "notes.png".into(),
            format!("snap-000000001-{id}.png"),
            format!("snap-000000001-{}.png", id.to_uppercase()),
            format!("snap-1-{id}.png"),
        ] {
            let name = format!("audio/{file}");
            fs::write(fresh.join(&name), [0u8; 100]).unwrap();
            let doc = json!({"files":{(name):100}});
            assert!(complete_meeting(&doc, &existing, &fresh).is_err());
        }
        assert_eq!(
            fs::read_to_string(existing.join("record.json")).unwrap(),
            "{}"
        );
    }
}
