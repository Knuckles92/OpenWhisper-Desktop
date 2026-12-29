//! Extra save folders are an explicit choice. A path in an imported document
//! is a suggestion, never permission to enumerate that path.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backup::{
    BackupError, BackupNames, BackupResult, SanitizedDatabase, is_path_inside, is_regular_file,
    is_symlink_or_reparse, resolve_path, safe_member, walk_owned_dir,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ImportFolders {
    pub recordings: Option<PathBuf>,
    pub meetings: Option<PathBuf>,
    pub captures: Option<PathBuf>,
}

impl ImportFolders {
    /// Mirror Python's per-folder overrides, then its main save location.
    /// This runs before the review step, so do not probe the proposed paths.
    pub(super) fn suggested(settings: &Value, source: &Path) -> Self {
        let absolute = |key: &str| {
            settings
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let main = absolute("save_directory");
        let folder = |kind: &str| {
            absolute(&format!("{kind}_directory"))
                .or_else(|| main.as_ref().map(|root| root.join(kind)))
                .filter(|path| path != &source.join(kind))
        };
        Self {
            recordings: folder("recordings"),
            meetings: folder("meetings"),
            captures: folder("captures"),
        }
    }

    pub(super) fn approved(
        &self,
        source: &Path,
        target: &Path,
        names: &BackupNames,
    ) -> BackupResult<Vec<(String, PathBuf)>> {
        let mut approved: Vec<(String, PathBuf)> = Vec::new();
        for (group, path) in [
            ("recordings", &self.recordings),
            ("meetings", &self.meetings),
            ("captures", &self.captures),
        ] {
            let Some(path) = path else { continue };
            if !path.is_absolute() || is_symlink_or_reparse(path) || !path.is_dir() {
                return Err(BackupError::Message(format!(
                    "Choose an existing {group} folder without a link or junction."
                )));
            }
            let resolved = resolve_path(path);
            if resolved == source.join(group) {
                continue;
            }
            let overlaps =
                |other: &Path| is_path_inside(&resolved, other) || is_path_inside(other, &resolved);
            if is_path_inside(source, &resolved)
                || overlaps(target)
                || names.owned.iter().any(|name| overlaps(&source.join(name)))
                || overlaps(&source.join(&names.restore_dir))
                || approved.iter().any(|(_, other)| overlaps(other))
            {
                return Err(BackupError::Message(format!(
                    "Choose a separate {group} folder outside the other import and destination folders."
                )));
            }
            approved.push((group.to_owned(), resolved));
        }
        Ok(approved)
    }
}

fn is_capture(folder: &Path) -> bool {
    ["walkthrough.json", "walkthrough_meta.json", "draft.json"]
        .iter()
        .any(|name| is_regular_file(&folder.join(name)))
}

/// Select only referenced recordings and meeting bundles, identified
/// Walkthroughs and standalone screenshots. The parent can be a shared folder.
pub(super) fn collect_extra(
    external: &[(String, PathBuf)],
    db: &SanitizedDatabase,
    names: &BackupNames,
    owned: &mut Vec<(String, PathBuf)>,
) -> BackupResult<BTreeSet<String>> {
    let mut added = BTreeSet::new();
    if external.is_empty() {
        return Ok(added);
    }
    let mut screenshots: BTreeSet<_> = owned
        .iter()
        .filter(|(key, _)| key.starts_with("data/captures/screenshots/"))
        .map(|(key, _)| key.to_lowercase())
        .collect();
    let mut occupied: BTreeSet<_> = owned
        .iter()
        .filter_map(|(key, _)| {
            let mut parts = key.strip_prefix("data/")?.split('/');
            Some(format!("{}/{}", parts.next()?, parts.next()?).to_lowercase())
        })
        .collect();
    for (group, folder) in external {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name == "devices" || name.starts_with(".deleting-") {
                continue;
            }
            let path = entry.path();
            let rel = format!("{group}/{name}");
            let member = format!("data/{rel}");
            let selected = match group.as_str() {
                "recordings" => db.required_assets.contains(&member),
                "meetings" => {
                    let Some(id) = db.meeting_dirs.get(&rel) else {
                        continue;
                    };
                    // A closed meeting must pass the same ownership check as
                    // an interrupted one before we walk this external folder.
                    if !crate::storage::meeting_folder_name(id, &name) {
                        return Err(BackupError::Message(format!(
                            "The saved folder {name} does not belong to meeting {id}."
                        )));
                    }
                    true
                }
                "captures" => {
                    if is_symlink_or_reparse(&path) || !path.is_dir() {
                        continue;
                    }
                    name == "screenshots" || is_capture(&path)
                }
                _ => false,
            };
            if !selected {
                continue;
            }
            safe_member(&member, names)?;
            if is_symlink_or_reparse(&path) {
                return Err(BackupError::Message(format!(
                    "A selected file or folder is a link: {rel}"
                )));
            }
            let mut files = Vec::new();
            if group == "recordings" && is_regular_file(&path) {
                files.push((member, path));
            } else if group == "captures" && name == "screenshots" {
                for shot in fs::read_dir(path)? {
                    let shot = shot?.path();
                    if !is_regular_file(&shot) {
                        continue;
                    }
                    let Some(file) = shot.file_name().and_then(|f| f.to_str()) else {
                        continue;
                    };
                    if !matches!(
                        file.rsplit('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "png" | "jpg" | "jpeg" | "webp"
                    ) {
                        continue;
                    }
                    let key = format!("{member}/{file}");
                    safe_member(&key, names)?;
                    files.push((key, shot));
                }
            } else if path.is_dir() && group != "recordings" {
                walk_owned_dir(&path, &rel, group, false, names, &mut files)?;
            } else {
                return Err(BackupError::Message(format!(
                    "Invalid media in the selected folder: {rel}"
                )));
            }
            if (group != "captures" || name != "screenshots")
                && !files.is_empty()
                && !occupied.insert(rel.to_lowercase())
            {
                return Err(BackupError::Message(format!(
                    "Two save folders contain {rel}. Resolve the duplicate before importing."
                )));
            }
            for (key, file) in files {
                if !added.insert(key.clone())
                    || (group == "captures"
                        && name == "screenshots"
                        && !screenshots.insert(key.to_lowercase()))
                {
                    return Err(BackupError::Message(format!(
                        "Duplicate import file: {key}"
                    )));
                }
                owned.push((key, file));
            }
        }
    }
    Ok(added)
}
