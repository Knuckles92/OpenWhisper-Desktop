//! Python host folder settings. Each computer has a distinct directory for
//! each record kind. Older locations remain readable for future-only changes.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ow_core::host_records::{HostedFile, HostedKey, HostedKind};
use ow_core::{AppPaths, AppSettings, identity::SaveFolders};
use serde::Serialize;
use serde_json::{Value, json};

use crate::records::{plain_path, regular_file, require_owner, safe_record_id};
use crate::{HostRecordStore, RemoteError};

const MAIN: &str = "remote_host_save_directory";
const CLIENTS: &str = "remote_host_client_directories";
const PREVIOUS: &str = "rust_previous_host_directories";
const DEVICE_ROOTS: &str = "rust_previous_device_folders";

pub(crate) type Resolver = Arc<dyn Fn() -> HostFolders + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Dictation,
    Meeting,
    Walkthrough,
}
pub(crate) const KINDS: [Kind; 3] = [Kind::Dictation, Kind::Meeting, Kind::Walkthrough];

impl From<HostedKind> for Kind {
    fn from(kind: HostedKind) -> Self {
        match kind {
            HostedKind::Dictation => Self::Dictation,
            HostedKind::Meeting => Self::Meeting,
        }
    }
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::Meeting => "meeting",
            Self::Walkthrough => "walkthrough",
        }
    }

    fn directory(self) -> &'static str {
        match self {
            Self::Dictation => "recordings",
            Self::Meeting => "meetings",
            Self::Walkthrough => "captures",
        }
    }

    fn local(self, folders: &SaveFolders) -> &Path {
        match self {
            Self::Dictation => &folders.recordings,
            Self::Meeting => &folders.meetings,
            Self::Walkthrough => &folders.captures,
        }
    }

    fn manifest(self) -> &'static str {
        if self == Self::Walkthrough {
            "walkthrough.json"
        } else {
            "record.json"
        }
    }
}

pub(crate) fn invalid(message: &str) -> RemoteError {
    RemoteError::InvalidInput(message.into())
}

fn path(value: &Value) -> Option<PathBuf> {
    let path = PathBuf::from(value.as_str()?.trim());
    (path.is_absolute()
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir))
    .then_some(path)
}

// On macOS the system temporary directory normally starts with /var/folders.
// Resolve only the two fixed OS aliases. Canonicalizing the entire path here
// would hide user-created links from checked_directory, including owner folders.
#[cfg(any(target_os = "macos", test))]
fn mac_storage_path(p: &Path, read_link: impl Fn(&Path) -> std::io::Result<PathBuf>) -> PathBuf {
    for (alias, real) in [("/var", "/private/var"), ("/tmp", "/private/tmp")] {
        if let Ok(tail) = p.strip_prefix(alias)
            && let Ok(link) = read_link(Path::new(alias))
            && Path::new("/").join(link) == Path::new(real)
        {
            return Path::new(real).join(tail);
        }
    }
    p.to_owned()
}

pub(crate) fn comparable(p: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    let resolved = mac_storage_path(p, |path| fs::read_link(path));
    #[cfg(target_os = "macos")]
    let p = resolved.as_path();
    if cfg!(windows) {
        PathBuf::from(p.to_string_lossy().replace('/', "\\").to_lowercase())
    } else {
        p.to_owned()
    }
}

pub(crate) fn overlaps(a: &Path, b: &Path) -> bool {
    let a = comparable(a);
    let b = comparable(b);
    a.starts_with(&b) || b.starts_with(&a)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFolders {
    data: Option<PathBuf>,
    local: SaveFolders,
    defaults: SaveFolders,
    main: Option<PathBuf>,
    clients: BTreeMap<String, PathBuf>,
    previous: BTreeMap<String, Vec<PathBuf>>,
    past_devices: BTreeMap<String, Vec<PathBuf>>,
}

impl HostFolders {
    /// Standalone store used without desktop settings.
    pub fn new(root: PathBuf) -> Self {
        let local = SaveFolders {
            recordings: root.clone(),
            meetings: root.clone(),
            captures: root,
        };
        Self {
            data: None,
            defaults: local.clone(),
            local,
            main: None,
            clients: BTreeMap::new(),
            previous: BTreeMap::new(),
            past_devices: BTreeMap::new(),
        }
    }

    pub fn from_settings(paths: &AppPaths, settings: &AppSettings) -> Self {
        let mut previous: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        if let Some(items) = settings.extra.get(PREVIOUS).and_then(Value::as_object) {
            for (id, values) in items {
                if let Some(values) = values.as_array()
                    && require_owner(id).is_ok()
                {
                    previous.insert(id.clone(), values.iter().filter_map(path).collect());
                }
            }
        }
        let mut past_devices = BTreeMap::new();
        if let Some(roots) = settings.extra.get(DEVICE_ROOTS).and_then(Value::as_object) {
            for kind in KINDS {
                if let Some(items) = roots.get(kind.name()).and_then(Value::as_array) {
                    let dirs = items
                        .iter()
                        .filter_map(path)
                        .filter(|p| p.ends_with("devices"))
                        .collect();
                    past_devices.insert(kind.name().to_owned(), dirs);
                }
            }
        }
        let clients = settings
            .extra
            .get(CLIENTS)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(id, _)| require_owner(id).is_ok())
            .filter_map(|(id, value)| Some((id.clone(), path(value)?)))
            .collect();
        Self {
            data: Some(paths.data_dir.clone()),
            local: SaveFolders::resolve(paths, &settings.general),
            defaults: SaveFolders::resolve(paths, &Default::default()),
            main: settings.extra.get(MAIN).and_then(path),
            clients,
            previous,
            past_devices,
        }
    }

    fn root(&self, owner: &str) -> Option<PathBuf> {
        self.clients
            .get(owner)
            .cloned()
            .or_else(|| self.main.as_ref().map(|p| p.join(owner)))
    }

    fn device_roots(&self, kind: Kind) -> Vec<PathBuf> {
        if self.data.is_none() && kind != Kind::Walkthrough {
            return vec![kind.local(&self.local).to_owned()];
        }
        let mut roots = vec![kind.local(&self.local).join("devices")];
        let default = kind.local(&self.defaults).join("devices");
        if roots[0] != default {
            roots.push(default);
        }
        if kind != Kind::Walkthrough
            && let Some(data) = &self.data
        {
            roots.push(data.join("remote_records/stored").join(kind.name()));
        }
        if let Some(old) = self.past_devices.get(kind.name()) {
            roots.extend(old.iter().cloned());
        }
        roots
    }

    /// Local folder moves deliberately skip devices/. Keep those earlier
    /// device directories indexed, and never place local files in a client's tree.
    pub fn local_folder_change(
        paths: &AppPaths,
        before: &AppSettings,
        after: &mut AppSettings,
    ) -> Result<(), RemoteError> {
        let mut host = Self::from_settings(paths, before);
        let next = SaveFolders::resolve(paths, &after.general);
        for kind in KINDS {
            let old = kind.local(&host.local);
            let target = kind.local(&next);
            if old == target {
                continue;
            }
            if host
                .main
                .iter()
                .chain(host.clients.values())
                .chain(host.previous.values().flatten())
                .any(|folder| overlaps(target, folder))
                || KINDS
                    .iter()
                    .flat_map(|k| host.device_roots(*k))
                    .any(|base| comparable(target).starts_with(comparable(&base)))
            {
                return Err(invalid(
                    "Keep local files separate from paired computers' folders.",
                ));
            }
            let devices = old.join("devices");
            if old != kind.local(&host.defaults) && plain_path(&devices, true) {
                let past = host.past_devices.entry(kind.name().to_owned()).or_default();
                if !past.contains(&devices) {
                    past.push(devices);
                }
            }
        }
        if !host.past_devices.is_empty() {
            after
                .extra
                .insert(DEVICE_ROOTS.into(), json!(host.past_devices));
        }
        Ok(())
    }

    fn bases(&self, owner: &str, kind: Kind) -> Vec<PathBuf> {
        if require_owner(owner).is_err() {
            return Vec::new();
        }
        let mut bases = Vec::new();
        if let Some(dir) = self.clients.get(owner) {
            bases.push(dir.join(kind.directory()));
        }
        if let Some(main) = &self.main {
            bases.push(main.join(owner).join(kind.directory()));
        }
        bases.extend(self.device_roots(kind).into_iter().map(|p| p.join(owner)));
        if let Some(dirs) = self.previous.get(owner) {
            bases.extend(dirs.iter().map(|p| p.join(kind.directory())));
        }
        let mut seen = BTreeSet::new();
        bases.retain(|p| seen.insert(comparable(p)));
        bases
    }

    pub(crate) fn primary(&self, owner: &str, kind: Kind) -> Result<PathBuf, RemoteError> {
        require_owner(owner)?;
        self.bases(owner, kind)
            .into_iter()
            .next()
            .ok_or_else(|| invalid("Missing host storage location."))
    }

    pub(crate) fn existing(&self, owner: &str, kind: Kind, id: &str) -> Option<PathBuf> {
        safe_record_id(id).ok()?;
        self.bases(owner, kind)
            .into_iter()
            .filter(|base| owned_folder(base, owner))
            .map(|base| base.join(id))
            .find(|p| plain_path(p, true) && regular_file(&p.join(kind.manifest())))
    }

    pub(crate) fn records(&self, owner: &str, kind: Kind) -> BTreeMap<String, PathBuf> {
        let mut records = BTreeMap::new();
        for base in self.bases(owner, kind) {
            if !owned_folder(&base, owner) {
                continue;
            }
            for entry in fs::read_dir(&base).into_iter().flatten().flatten() {
                let path = entry.path();
                if let Some(id) = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| safe_record_id(s).ok())
                    && plain_path(&path, true)
                    && regular_file(&path.join(kind.manifest()))
                {
                    records.entry(id).or_insert(path);
                }
            }
        }
        records
    }

    // A display hint for the local owner only. Identity always comes from the
    // validated folder ID, never a client-supplied name.
    fn former_name(&self, owner: &str) -> String {
        for kind in KINDS {
            for base in self.bases(owner, kind) {
                let marker = base.join("owner.json");
                if owned_folder(&base, owner)
                    && regular_file(&marker)
                    && let Ok(bytes) = fs::read(marker)
                    && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
                    && let Some(name) = value["name"].as_str().filter(|n| !n.trim().is_empty())
                {
                    return name.to_owned();
                }
            }
        }
        "Former computer".to_owned()
    }

    /// Only enumerate validated, committed folders. Staging and exports do not
    /// belong in the desktop history, even after an interrupted backup.
    pub fn index_files(&self) -> Vec<HostedFile> {
        let mut files = Vec::new();
        for kind in [HostedKind::Dictation, HostedKind::Meeting] {
            for owner in self.owners(kind.into()) {
                for (record, path) in self.records(&owner, kind.into()) {
                    let key = HostedKey {
                        kind,
                        owner: owner.clone(),
                        record,
                    };
                    files.push(HostedFile {
                        key,
                        manifest: path.join("record.json"),
                    });
                }
            }
        }
        files
    }

    /// Audio follows the current folder after moves. Never treat the value
    /// supplied in a bundle as a native path.
    pub fn indexed_audio(&self, key: &HostedKey, audio: Option<&str>) -> Option<PathBuf> {
        let dir = self
            .existing(&key.owner, key.kind.into(), &key.record)?
            .join("audio");
        if !plain_path(&dir, true) {
            return None;
        }
        match key.kind {
            HostedKind::Dictation => {
                let file = crate::records::safe_name(audio?).ok()?;
                let name = file.strip_prefix("audio/")?;
                if name.contains('/') || !name.to_ascii_lowercase().ends_with(".wav") {
                    return None;
                }
                let path = dir.join(name);
                regular_file(&path).then_some(path)
            }
            HostedKind::Meeting => [
                "mix_session.wav",
                "meeting-mix.wav",
                "mic_session.wav",
                "loopback_session.wav",
                "session_mic.wav",
                "session_loopback.wav",
            ]
            .iter()
            .map(|name| dir.join(name))
            .find(|p| regular_file(p)),
        }
    }

    /// Resolve the current folder after moves. Never trust a client-provided
    /// absolute path or play an arbitrary attachment for an incomplete session.
    pub fn meeting_audio(&self, key: &HostedKey) -> Option<ow_core::meeting_audio::MeetingAudio> {
        use ow_core::meeting_audio::MeetingAudio;
        if key.kind != HostedKind::Meeting {
            return None;
        }
        use crate::record_download::{MeetingPreview, meeting_audio};
        let root = self.existing(&key.owner, key.kind.into(), &key.record)?;
        let dir = root.join("audio");
        if !plain_path(&dir, true) {
            return None;
        }
        let doc = crate::records::read_json_object(&root.join("record.json"))?;
        let preview = meeting_audio(&key.record, &doc, |member| {
            let file = root.join(member);
            if !regular_file(&file) {
                return None;
            }
            Some(file.metadata().ok()?.len())
        })
        .ok()??;
        Some(match preview {
            MeetingPreview::Track(name, _) => MeetingAudio::Track(root.join(name)),
            MeetingPreview::Chunks(parts) => MeetingAudio::Chunks {
                dir,
                cache_dir: None,
                parts,
            },
        })
    }

    /// Only declared files in the indexed owner's copy are available to the
    /// host's desktop. A peer-supplied path or spool directory is never used.
    pub fn meeting_screenshots(&self, key: &HostedKey) -> Vec<PathBuf> {
        use ow_core::meeting_screenshots::{MAX_BYTES, MeetingScreenshot};
        if key.kind != HostedKind::Meeting {
            return Vec::new();
        }
        let Some(root) = self.existing(&key.owner, Kind::Meeting, &key.record) else {
            return Vec::new();
        };
        let Some(doc) = crate::records::read_json_object(&root.join("record.json")) else {
            return Vec::new();
        };
        if doc["kind"] != "meeting"
            || doc["session"]["id"] != key.record
            || !plain_path(&root.join("audio"), true)
        {
            return Vec::new();
        }
        let Some(files) = doc["files"].as_object() else {
            return Vec::new();
        };
        files
            .iter()
            .filter_map(|(name, size)| {
                MeetingScreenshot::from_member(name)?;
                let size = size.as_u64()?;
                let path = root.join(name);
                (size <= MAX_BYTES && regular_file(&path) && path.metadata().ok()?.len() == size)
                    .then_some(path)
            })
            .collect()
    }

    pub(crate) fn owners(&self, kind: Kind) -> Vec<String> {
        let mut ids: BTreeSet<_> = self
            .clients
            .keys()
            .chain(self.previous.keys())
            .cloned()
            .collect();
        for root in self.device_roots(kind).iter().chain(self.main.iter()) {
            if !plain_path(root, true) {
                continue;
            }
            for entry in fs::read_dir(root).into_iter().flatten().flatten() {
                if let Ok(id) = entry.file_name().into_string()
                    && require_owner(&id).is_ok()
                    && plain_path(&entry.path(), true)
                {
                    ids.insert(id);
                }
            }
        }
        ids.into_iter().collect()
    }

    /// Map each owned remote record into the archive's portable device layout.
    /// Never walk an entire user-selected host folder as part of a backup.
    pub fn backup_folders(
        paths: &AppPaths,
        settings: &AppSettings,
        include_recordings: bool,
    ) -> Vec<(String, PathBuf)> {
        let folders = Self::from_settings(paths, settings);
        let mut external = folders.local.moved_from(paths);
        if !include_recordings {
            return external;
        }
        for kind in KINDS {
            let group = kind.directory();
            for owner in folders.owners(kind) {
                let mut included_name = false;
                for (id, dir) in folders.records(&owner, kind) {
                    let suffix = format!("devices/{owner}/{id}");
                    // These paths are walked already as local save folders.
                    if dir == kind.local(&folders.local).join(&suffix)
                        || dir == paths.data_dir.join(group).join(&suffix)
                    {
                        continue;
                    }
                    // A restored owner is identified by ID. Preserve the display
                    // name too, so a person can recognize the old computer.
                    if !included_name
                        && let Some(parent) = dir.parent()
                        && regular_file(&parent.join("owner.json"))
                    {
                        external.push((
                            format!("{group}/devices/{owner}/owner.json"),
                            parent.join("owner.json"),
                        ));
                        included_name = true;
                    }
                    external.push((format!("{group}/{suffix}"), dir));
                }
            }
        }
        external
    }

    /// Updates stay with their last copy, including after a future-only change.
    pub(crate) fn destination(
        &self,
        owner: &str,
        kind: Kind,
        id: &str,
    ) -> Result<PathBuf, RemoteError> {
        safe_record_id(id)?;
        if let Some(path) = self.existing(owner, kind, id) {
            return Ok(path);
        }
        let path = self.primary(owner, kind)?.join(id);
        if path.try_exists()? {
            return Err(invalid(
                "Another folder occupies this record's destination.",
            ));
        }
        Ok(path)
    }
}

pub(crate) fn checked_directory(dir: &Path) -> Result<(), RemoteError> {
    #[cfg(target_os = "macos")]
    let dir = comparable(dir);
    for part in dir.ancestors().take_while(|p| p.parent().is_some()) {
        match part.symlink_metadata() {
            Ok(_) if !plain_path(part, true) => {
                return Err(invalid("A storage path contains a link or a file."));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    Ok(())
}

fn owned_folder(path: &Path, owner: &str) -> bool {
    if !plain_path(path, true) || checked_directory(path).is_err() {
        return false;
    }
    let meta = path.join("owner.json");
    match meta.symlink_metadata() {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        Ok(info) => {
            regular_file(&meta)
                && info.len() < 4096
                && fs::read(&meta)
                    .ok()
                    .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
                    .is_some_and(|v| v["id"] == owner)
        }
    }
}

pub(crate) fn ensure_owned(path: &Path, owner: &str, name: &str) -> Result<(), RemoteError> {
    require_owner(owner)?;
    checked_directory(path)?;
    fs::create_dir_all(path)?;
    if !owned_folder(path, owner) {
        return Err(invalid(
            "That folder belongs to a different computer or cannot be used.",
        ));
    }
    let target = path.join("owner.json");
    if target.try_exists()? {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(path)?;
    file.write_all(&serde_json::to_vec(
        &json!({"id":owner,"name":name.chars().take(120).collect::<String>()}),
    )?)?;
    file.persist_noclobber(target).map_err(|e| e.error)?;
    Ok(())
}

/// The settings screen includes paired computers before their first upload and
/// former computers with records. Device credentials never leave the host.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostFolderState {
    pub main: String,
    pub computers: Vec<ComputerFolder>,
    pub locations: Vec<HostLocation>,
    pub moved: usize,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostLocation {
    pub kind: &'static str,
    pub path: String,
    pub count: usize,
    pub bytes: u64,
}

impl HostFolderState {
    /// Only a current host location can be opened. A newly configured folder
    /// can be absent until the next transfer, so reveal its nearest parent.
    pub fn folder_to_open(&self, requested: &str) -> Result<PathBuf, RemoteError> {
        let location = self.locations.iter().find(|row| row.path == requested);
        let path = Path::new(requested);
        if !path.is_absolute()
            || (location.is_none()
                && self.main != requested
                && !self.computers.iter().any(|row| row.folder == requested))
        {
            return Err(invalid("This host folder is no longer configured."));
        }
        let folder = if location.is_some_and(|row| row.kind == "database") {
            path.parent()
                .ok_or_else(|| invalid("No database folder."))?
        } else {
            path
        };
        checked_directory(folder)?;
        folder
            .ancestors()
            .find(|dir| dir.is_dir())
            .map(Path::to_owned)
            .ok_or_else(|| invalid("The host folder is unavailable."))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ComputerFolder {
    pub device_id: String,
    pub name: String,
    pub paired: bool,
    /// A former computer's records can belong to exactly one current pairing.
    pub assigned_to: Option<String>,
    pub counts: BTreeMap<String, usize>,
    pub custom: bool,
    pub folder: String,
    pub records: usize,
    pub bytes: u64,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostFolderChange {
    pub device_id: Option<String>,
    pub path: String,
    pub move_existing: bool,
}

fn display(dir: Option<&Path>) -> String {
    dir.map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl HostFolders {
    /// Update only these keys, leaving concurrent pairing and preference edits intact.
    pub fn apply_to(&self, settings: &mut AppSettings) {
        settings
            .extra
            .insert(MAIN.into(), json!(display(self.main.as_deref())));
        settings.extra.insert(CLIENTS.into(), json!(self.clients));
        if self.previous.is_empty() {
            settings.extra.remove(PREVIOUS);
        } else {
            settings.extra.insert(PREVIOUS.into(), json!(self.previous));
        }
    }

    fn validate_target(&self, owner: Option<&str>, target: &Path) -> Result<(), RemoteError> {
        if !target.is_absolute()
            || target
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || target.to_string_lossy().chars().any(char::is_control)
        {
            return Err(invalid(
                "Choose a full folder path without parent directory components.",
            ));
        }
        checked_directory(target)?;
        if self.data.as_ref().is_some_and(|data| {
            comparable(data).starts_with(comparable(target))
                || overlaps(&data.join("remote_records"), target)
                || self
                    .past_devices
                    .values()
                    .flatten()
                    .any(|old| overlaps(old, target))
        }) || KINDS.iter().any(|k| {
            overlaps(k.local(&self.local), target) || overlaps(k.local(&self.defaults), target)
        }) {
            return Err(invalid(
                "Choose a host folder separate from local recordings, meetings and Walkthroughs.",
            ));
        }
        if self
            .clients
            .iter()
            .any(|(id, p)| Some(id.as_str()) != owner && overlaps(p, target))
            || owner.is_some() && self.main.as_ref().is_some_and(|p| overlaps(p, target))
            || self.previous.iter().any(|(id, dirs)| {
                Some(id.as_str()) != owner
                    && dirs.iter().any(|p| {
                        overlaps(p, target)
                            && !(owner.is_none() && comparable(&target.join(id)) == comparable(p))
                    })
            })
        {
            return Err(invalid(
                "Choose a separate folder for each computer outside the main host folder.",
            ));
        }
        fs::create_dir_all(target)?;
        tempfile::NamedTempFile::new_in(target)?;
        Ok(())
    }

    fn changed(
        &self,
        change: &HostFolderChange,
        computers: &[ComputerFolder],
    ) -> Result<Self, RemoteError> {
        let mut next = self.clone();
        let owner = change.device_id.as_deref();
        if let Some(id) = owner {
            require_owner(id)?;
            if !computers.iter().any(|c| c.device_id == id) {
                return Err(invalid(
                    "That computer is no longer paired and has no stored records.",
                ));
            }
        }
        let target = (!change.path.trim().is_empty()).then(|| PathBuf::from(change.path.trim()));
        if let Some(dir) = &target {
            self.validate_target(owner, dir)?;
        }
        if let Some(id) = owner {
            if let Some(dir) = target {
                next.clients.insert(id.to_owned(), dir);
            } else {
                next.clients.remove(id);
            }
        } else {
            next.main = target;
        }
        Ok(next)
    }
}

impl HostRecordStore {
    pub fn folder_state(&self, paths: &AppPaths, settings: &AppSettings) -> HostFolderState {
        let folders = HostFolders::from_settings(paths, settings);
        let mut usage = self.usage_by_kind();
        let mut locations: Vec<_> = KINDS
            .into_iter()
            .map(|kind| {
                let path = folders
                    .main
                    .clone()
                    .unwrap_or_else(|| kind.local(&folders.local).join("devices"));
                let rows = usage.values().filter_map(|kinds| kinds.get(kind.name()));
                HostLocation {
                    kind: kind.name(),
                    path: display(Some(&path)),
                    count: rows.clone().map(|row| row.count).sum(),
                    bytes: rows.map(|row| row.bytes).sum(),
                }
            })
            .collect();
        let temporary = self.temporary_usage().unwrap_or_default();
        locations.push(HostLocation {
            kind: "temporary",
            path: display(Some(&paths.data_dir.join("remote_records"))),
            count: temporary.count,
            bytes: temporary.bytes,
        });
        let database = paths.database_file();
        locations.push(HostLocation {
            kind: "database",
            path: display(Some(&database)),
            count: usize::from(regular_file(&database)),
            bytes: database
                .symlink_metadata()
                .map(|info| info.len())
                .unwrap_or_default(),
        });
        let mut names = BTreeMap::new();
        let mut assigned = BTreeMap::new();
        for device in &settings.remote.remote_host_devices {
            if let Some(id) = device["id"].as_str()
                && require_owner(id).is_ok()
            {
                let name = device["name"].as_str().unwrap_or(id);
                names.insert(id.to_owned(), name.to_owned());
                for owner in device["record_owner_ids"].as_array().into_iter().flatten() {
                    if let Some(owner) = owner.as_str() {
                        assigned
                            .entry(owner.to_owned())
                            .or_insert_with(|| id.to_owned());
                    }
                }
            }
        }
        let ids: BTreeSet<_> = names
            .keys()
            .chain(usage.keys())
            .chain(folders.clients.keys())
            .cloned()
            .collect();
        let mut computers: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let kinds = usage.remove(&id).unwrap_or_default();
                let paired = names.contains_key(&id);
                ComputerFolder {
                    folder: display(folders.root(&id).as_deref()),
                    custom: folders.clients.contains_key(&id),
                    name: names
                        .remove(&id)
                        .unwrap_or_else(|| folders.former_name(&id)),
                    paired,
                    assigned_to: if paired { None } else { assigned.remove(&id) },
                    device_id: id,
                    records: kinds.values().map(|k| k.count).sum(),
                    bytes: kinds.values().map(|k| k.bytes).sum(),
                    counts: kinds
                        .into_iter()
                        .map(|(name, kind)| (name, kind.count))
                        .collect(),
                }
            })
            .collect();
        computers.sort_by_key(|c| std::cmp::Reverse(c.bytes));
        HostFolderState {
            main: display(folders.main.as_deref()),
            computers,
            locations,
            moved: 0,
        }
    }

    /// Keep transfers paused through migration and the settings write. Failures
    /// unwind moves in reverse order without erasing the original records.
    pub fn change_folder(
        &self,
        paths: &AppPaths,
        settings: &AppSettings,
        change: &HostFolderChange,
        save: impl FnOnce(&HostFolders) -> Result<(), RemoteError>,
    ) -> Result<usize, RemoteError> {
        let gate = self.gate();
        let _pause = gate
            .pause(std::time::Duration::from_secs(10))
            .map_err(|e| RemoteError::RecordsBusy(e.0))?;
        let before = HostFolders::from_settings(paths, settings);
        let state = self.folder_state(paths, settings);
        let mut next = before.changed(change, &state.computers)?;
        let mut moves = crate::host_moves::Moves::default();
        for computer in &state.computers {
            let id = &computer.device_id;
            let affected = match &change.device_id {
                Some(selected) => selected == id,
                None => !computer.custom,
            };
            if !affected {
                continue;
            }
            let new_root = next.root(id);
            for kind in KINDS {
                let target = next.primary(id, kind)?;
                if target.try_exists()? {
                    if !owned_folder(&target, id) {
                        return Err(invalid("A destination folder belongs to another computer."));
                    }
                    if new_root.is_some()
                        && !target.join("owner.json").try_exists()?
                        && fs::read_dir(&target)?.next().is_some()
                    {
                        return Err(invalid(
                            "Choose an empty destination or a folder saved for this computer.",
                        ));
                    }
                }
                if change.move_existing {
                    let records = before.records(id, kind);
                    if !records.is_empty() {
                        moves.prepare(&target, id, &computer.name)?;
                        for (record, source) in records {
                            moves.transfer(source, target.join(record))?;
                        }
                    }
                }
            }
            if change.move_existing {
                next.previous.remove(id);
            } else if computer.records > 0
                && let Some(old) = before.root(id)
                && Some(&old) != new_root.as_ref()
            {
                let earlier = next.previous.entry(id.clone()).or_default();
                if !earlier.contains(&old) {
                    earlier.push(old);
                }
            }
        }
        save(&next)?;
        Ok(moves.commit())
    }
}

#[cfg(test)]
mod storage_path_tests {
    use super::*;

    #[test]
    fn mac_temporary_roots_only_resolve_the_expected_system_alias() {
        for (path, link, expected) in [
            (
                "/var/folders/test/owner",
                "private/var",
                "/private/var/folders/test/owner",
            ),
            ("/tmp/owner", "/private/tmp", "/private/tmp/owner"),
            ("/tmp/owner", "/different", "/tmp/owner"),
            ("/various/owner", "private/var", "/various/owner"),
            (
                "/var/folders/link/owner",
                "private/var",
                "/private/var/folders/link/owner",
            ),
        ] {
            let result = mac_storage_path(Path::new(path), |p| {
                assert!(p == Path::new("/var") || p == Path::new("/tmp"));
                Ok(PathBuf::from(link))
            });
            assert_eq!(result, Path::new(expected));
        }
    }

    #[cfg(unix)]
    #[test]
    fn storage_under_system_temp_still_rejects_nested_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let linked = root.path().join("link");
        std::os::unix::fs::symlink(root.path(), &linked).unwrap();
        assert!(checked_directory(&root.path().join("devices/test")).is_ok());
        assert!(checked_directory(&linked.join("devices/test")).is_err());
    }
}
