//! Manual dictation, meeting and Walkthrough sharing protocol (`a17-retention`, `a18-records-transfer-by-hand`)
//! with backup lock gating (`a17-backup-transfer`) and staged host record storage.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ow_core::host_records::{is_ordinary_segment, valid_record_id};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::RemoteError;
use crate::pairing::PairedDevice;
use crate::record_files::{FileRecordKind, folder_bytes};
use crate::wire::{RECORD_CHUNK_BYTES, hex_encode_lower};

/// Maximum declared total size for a single record upload (64 GiB).
pub const MAX_RECORD_BYTES: u64 = 64u64 << 30;

/// Maximum size for `record.json` manifest (256 MiB).
pub const MAX_MANIFEST_BYTES: u64 = 256u64 << 20;

/// Maximum files in a single record upload.
pub const MAX_RECORD_FILES: u64 = 50_000;

/// Required manifest filename inside every uploaded or exported record.
pub const RECORD_MANIFEST_FILE: &str = "record.json";

const STAGING_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const EXPORT_TTL: Duration = Duration::from_secs(15 * 60);
const FREE_SPACE_MARGIN: u64 = 1 << 30;

/// Error returned when the backup lock gate is held or an upload conflict prevents transfer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RecordsBusy(pub String);

// ---------------------------------------------------------------------------
// RecordGate: Backup Lock Gate (`a17-backup-transfer`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct GateInner {
    active: usize,
    paused: bool,
}

/// Coordinates active record transfers with desktop backup/recovery pauses.
///
/// While paused (holding a [`BackupPauseGuard`]), any new manual transfer or host record request
/// immediately fails with [`RecordsBusy`]. Dropping the guard automatically releases the gate even
/// on error or cancellation.
#[derive(Debug, Default)]
pub struct RecordGate {
    inner: Mutex<GateInner>,
    changed: Condvar,
}

/// RAII guard for an active record transfer request.
pub struct RecordRequestGuard<'a> {
    gate: &'a RecordGate,
}

impl Drop for RecordRequestGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .gate
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.active = guard.active.saturating_sub(1);
        if guard.active == 0 {
            self.gate.changed.notify_all();
        }
    }
}

/// RAII guard holding the backup lock pause on a [`RecordGate`].
pub struct BackupPauseGuard<'a> {
    gate: &'a RecordGate,
}

impl Drop for BackupPauseGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .gate
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.paused = false;
        self.gate.changed.notify_all();
    }
}

impl RecordGate {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires a transfer slot, failing immediately with [`RecordsBusy`] if a backup holds the gate.
    pub fn request(&self) -> Result<RecordRequestGuard<'_>, RecordsBusy> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.paused {
            return Err(RecordsBusy(
                "Record transfers are paused while a backup is running. Try again when it finishes."
                    .to_owned(),
            ));
        }
        guard.active += 1;
        Ok(RecordRequestGuard { gate: self })
    }

    /// Pauses new transfers and waits up to `timeout` for active transfers to drain.
    pub fn pause(&self, timeout: Duration) -> Result<BackupPauseGuard<'_>, RecordsBusy> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.paused {
            return Err(RecordsBusy(
                "Record transfers are already paused for a backup.".to_owned(),
            ));
        }
        guard.paused = true;
        let deadline = Instant::now() + timeout;
        while guard.active > 0 {
            let now = Instant::now();
            if now >= deadline {
                guard.paused = false;
                self.changed.notify_all();
                return Err(RecordsBusy(
                    "A record transfer is still running. Try the backup again shortly.".to_owned(),
                ));
            }
            let (next_guard, wait_res) = self
                .changed
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next_guard;
            if wait_res.timed_out() && guard.active > 0 {
                guard.paused = false;
                self.changed.notify_all();
                return Err(RecordsBusy(
                    "A record transfer is still running. Try the backup again shortly.".to_owned(),
                ));
            }
        }
        Ok(BackupPauseGuard { gate: self })
    }

    /// Returns `true` if the gate is currently paused for backup.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paused
    }
}

// ---------------------------------------------------------------------------
// Path & Identifier Validation
// ---------------------------------------------------------------------------

/// Validates a relative record file path (up to 4 `/`-separated safe segments, no traversal or
/// Windows device names).
pub fn safe_name(name: &str) -> Result<String, RemoteError> {
    if name.is_empty() || name.len() > 400 {
        return Err(RemoteError::InvalidInput(
            "Invalid file name in record.".to_owned(),
        ));
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.len() > 4 || !parts.iter().all(|p| is_ordinary_segment(p)) {
        return Err(RemoteError::InvalidInput(
            "Invalid file name in record.".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// Validates a record or revision ID (`[A-Za-z0-9][A-Za-z0-9_-]{0,63}`, not a Windows device name).
pub fn safe_record_id(id: &str) -> Result<String, RemoteError> {
    if !valid_record_id(id) {
        return Err(RemoteError::InvalidInput("Invalid record id.".to_owned()));
    }
    Ok(id.to_owned())
}

/// Validates a remote record kind.
pub fn safe_kind(kind: &str) -> Result<String, RemoteError> {
    if matches!(kind, "dictation" | "meeting" | "walkthrough") {
        Ok(kind.to_owned())
    } else {
        Err(RemoteError::InvalidInput(
            "Unknown kind of record.".to_owned(),
        ))
    }
}

pub(crate) fn require_owner(id: &str) -> Result<(), RemoteError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(RemoteError::InvalidInput(
            "Invalid record owner.".to_owned(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// RecordKindAdapter & HostRecordStore
// ---------------------------------------------------------------------------

/// Summary counts for one record kind stored on the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RecordKindSummary {
    pub count: usize,
    pub bytes: u64,
}

/// Pluggable host storage backend for one record kind.
pub trait RecordKindAdapter: Send + Sync {
    /// Where import will put this record, including a previous save location
    /// for updates. In-memory adapters have no second volume to check.
    fn destination(&self, _owner: &str, _id: &str) -> Result<Option<PathBuf>, RemoteError> {
        Ok(None)
    }

    fn import_record(
        &self,
        record_id: &str,
        staged_files_dir: &Path,
        manifest: &Value,
        owner: &PairedDevice,
    ) -> Result<Value, RemoteError>;

    fn list(&self, owner_id: &str, query: &str, limit: usize) -> Vec<Value>;

    fn export_record(
        &self,
        owner_id: &str,
        record_id: &str,
        dest_dir: &Path,
    ) -> Result<BTreeMap<String, PathBuf>, RemoteError>;

    fn stored_files(&self, owner_id: &str, record_id: &str) -> Value;

    fn remove(&self, owner_id: &str, record_id: &str) -> bool;

    fn remove_version(
        &self,
        _owner_id: &str,
        _record_id: &str,
        _revision: &str,
    ) -> Result<bool, RemoteError> {
        Err(RemoteError::InvalidInput(
            "This host cannot verify the selected record copy.".to_owned(),
        ))
    }

    fn delete_all(&self, owner_id: &str) -> usize;

    fn summary(&self, owner_id: &str) -> RecordKindSummary;

    fn owns(&self, owner_id: &str, record_id: &str) -> bool;

    /// Computers with records of this kind here.
    fn owners(&self) -> Vec<String> {
        Vec::new()
    }
}

/// How much paired computers may keep here, in bytes. Zero is no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageLimits {
    pub total: u64,
    pub per_computer: u64,
}

type LimitsProvider = Arc<dyn Fn() -> StorageLimits + Send + Sync>;
type SpaceProvider = Arc<dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync>;

// Python reports storage exhaustion as a plain runtime error. Both clients
// interpret bad_request as a changed file and abort the upload.
fn storage_refusal(message: impl Into<String>) -> RemoteError {
    RemoteError::Request {
        code: None,
        message: message.into(),
        retry_after_ms: None,
    }
}

/// In-memory [`RecordKindAdapter`] suitable for unit/integration tests and ephemeral hosts.
#[derive(Debug, Default)]
pub struct InMemoryRecordKind {
    records: Mutex<HashMap<(String, String), StoredRecordEntry>>,
}

#[derive(Debug, Clone)]
struct StoredRecordEntry {
    manifest: Value,
    files: BTreeMap<String, Vec<u8>>,
}

impl InMemoryRecordKind {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl RecordKindAdapter for InMemoryRecordKind {
    fn import_record(
        &self,
        record_id: &str,
        staged_files_dir: &Path,
        manifest: &Value,
        owner: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        let mut files = BTreeMap::new();
        collect_files_recursive(staged_files_dir, staged_files_dir, &mut files)?;
        let mut stored_manifest = manifest.clone();
        if let Some(obj) = stored_manifest.as_object_mut() {
            obj.entry("id").or_insert_with(|| json!(record_id));
            obj.insert("origin_device_id".to_owned(), json!(owner.id));
            obj.insert("origin_device_name".to_owned(), json!(owner.name));
        }
        let mut guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(
            (owner.id.clone(), record_id.to_owned()),
            StoredRecordEntry {
                manifest: stored_manifest,
                files,
            },
        );
        Ok(json!({"record_id": record_id}))
    }

    fn list(&self, owner_id: &str, query: &str, limit: usize) -> Vec<Value> {
        let guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let q = query.trim().to_ascii_lowercase();
        let mut items: Vec<Value> = guard
            .iter()
            .filter(|((owner, _), _)| owner == owner_id)
            .filter(|(_, entry)| {
                if q.is_empty() {
                    return true;
                }
                entry.manifest.to_string().to_ascii_lowercase().contains(&q)
            })
            .map(|(_, entry)| entry.manifest.clone())
            .collect();
        items.truncate(limit);
        items
    }

    fn export_record(
        &self,
        owner_id: &str,
        record_id: &str,
        dest_dir: &Path,
    ) -> Result<BTreeMap<String, PathBuf>, RemoteError> {
        let entry = {
            let guard = self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .get(&(owner_id.to_owned(), record_id.to_owned()))
                .cloned()
        }
        .ok_or_else(|| RemoteError::NotFound("No such record.".to_owned()))?;

        let mut out = BTreeMap::new();
        for (rel, bytes) in &entry.files {
            let dest = dest_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dest, bytes)?;
            out.insert(rel.clone(), dest);
        }
        let manifest_path = dest_dir.join(RECORD_MANIFEST_FILE);
        if !out.contains_key(RECORD_MANIFEST_FILE) {
            fs::write(&manifest_path, serde_json::to_vec(&entry.manifest)?)?;
            out.insert(RECORD_MANIFEST_FILE.to_owned(), manifest_path);
        }
        Ok(out)
    }

    fn stored_files(&self, owner_id: &str, record_id: &str) -> Value {
        let guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get(&(owner_id.to_owned(), record_id.to_owned())) else {
            return json!({});
        };
        let sizes: BTreeMap<_, _> = entry
            .files
            .iter()
            .filter(|(n, _)| n.as_str() != RECORD_MANIFEST_FILE)
            .map(|(name, data)| (name, data.len()))
            .collect();
        json!(sizes)
    }

    fn remove(&self, owner_id: &str, record_id: &str) -> bool {
        let mut guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .remove(&(owner_id.to_owned(), record_id.to_owned()))
            .is_some()
    }

    fn delete_all(&self, owner_id: &str) -> usize {
        let mut guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|(owner, _), _| owner != owner_id);
        before - guard.len()
    }

    fn summary(&self, owner_id: &str) -> RecordKindSummary {
        let guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut count = 0usize;
        let mut bytes = 0u64;
        for ((owner, _), entry) in guard.iter() {
            if owner == owner_id {
                count += 1;
                bytes += entry.files.values().map(|v| v.len() as u64).sum::<u64>();
            }
        }
        RecordKindSummary { count, bytes }
    }

    fn owns(&self, owner_id: &str, record_id: &str) -> bool {
        let guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.contains_key(&(owner_id.to_owned(), record_id.to_owned()))
    }
}

fn collect_files_recursive(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), RemoteError> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| RemoteError::InvalidInput(e.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, fs::read(&path)?);
        }
    }
    Ok(())
}

/// Staged host record store handling OpenWhisper's `records_*` wire operations with backup lock
/// gating via [`RecordGate`].
pub struct HostRecordStore {
    root: PathBuf,
    kinds: BTreeMap<String, Arc<dyn RecordKindAdapter>>,
    gate: Arc<RecordGate>,
    op_lock: Mutex<()>,
    limits: LimitsProvider,
    available_space: SpaceProvider,
}

impl HostRecordStore {
    /// Creates a new [`HostRecordStore`] staging uploads/exports under `root`.
    #[must_use]
    pub fn new(
        root: PathBuf,
        kinds: BTreeMap<String, Arc<dyn RecordKindAdapter>>,
        gate: Arc<RecordGate>,
    ) -> Self {
        Self {
            root,
            kinds,
            gate,
            op_lock: Mutex::new(()),
            limits: Arc::new(StorageLimits::default),
            available_space: Arc::new(|path| fs2::available_space(path)),
        }
    }

    /// Keep records as files in `root`.
    #[must_use]
    pub fn on_disk(root: PathBuf) -> Self {
        let kinds = ["dictation", "meeting"]
            .into_iter()
            .map(|kind| {
                let store: Arc<dyn RecordKindAdapter> =
                    Arc::new(FileRecordKind::new(root.join("stored").join(kind)));
                (kind.to_owned(), store)
            })
            .collect();
        let captures = root.join("stored").join("walkthrough");
        Self::new(root, kinds, Arc::new(RecordGate::new())).with_walkthroughs(move || {
            crate::walkthrough_records::CaptureFolders::new(captures.clone())
        })
    }

    /// Re-evaluate the desktop's save folders when handling each transfer.
    #[must_use]
    pub fn with_walkthroughs(
        mut self,
        folders: impl Fn() -> crate::walkthrough_records::CaptureFolders + Send + Sync + 'static,
    ) -> Self {
        self.kinds.insert(
            "walkthrough".to_owned(),
            Arc::new(crate::walkthrough_records::WalkthroughRecords::new(folders)),
        );
        self
    }

    /// Resolve all three record locations from the latest host settings.
    #[must_use]
    pub fn with_save_folders(
        self,
        folders: impl Fn() -> crate::host_folders::HostFolders + Send + Sync + 'static,
    ) -> Self {
        self.install_folders(Arc::new(folders), None)
    }

    /// The desktop supplies a synchronous transaction for committed record changes.
    #[must_use]
    pub fn with_indexed_folders(
        self,
        folders: impl Fn() -> crate::host_folders::HostFolders + Send + Sync + 'static,
        index: impl Fn(ow_core::host_records::HostIndexChange) -> Result<(), RemoteError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.install_folders(Arc::new(folders), Some(Arc::new(index)))
    }

    fn install_folders(
        mut self,
        resolver: crate::host_folders::Resolver,
        index: Option<crate::record_files::Index>,
    ) -> Self {
        use crate::host_folders::Kind;
        for kind in [Kind::Dictation, Kind::Meeting] {
            self.kinds.insert(
                kind.name().to_owned(),
                Arc::new(FileRecordKind::with_folders(
                    Arc::clone(&resolver),
                    kind,
                    index.clone(),
                )),
            );
        }
        self.with_walkthroughs(move || resolver())
    }

    pub(crate) fn supports_walkthroughs(&self) -> bool {
        self.kinds.contains_key("walkthrough")
    }

    /// Refuse uploads that would go over a limit, read again for each one.
    #[must_use]
    pub fn with_limits(
        mut self,
        limits: impl Fn() -> StorageLimits + Send + Sync + 'static,
    ) -> Self {
        self.limits = Arc::new(limits);
        self
    }

    /// Read available bytes on the volume containing an existing directory.
    #[must_use]
    pub fn with_available_space(
        mut self,
        read: impl Fn(&Path) -> std::io::Result<u64> + Send + Sync + 'static,
    ) -> Self {
        self.available_space = Arc::new(read);
        self
    }

    pub(crate) fn usage_by_kind(&self) -> BTreeMap<String, BTreeMap<String, RecordKindSummary>> {
        let mut out = BTreeMap::<String, BTreeMap<String, RecordKindSummary>>::new();
        for (name, kind) in &self.kinds {
            for owner in kind.owners() {
                let used = kind.summary(&owner);
                if used.count > 0 {
                    out.entry(owner).or_default().insert(name.clone(), used);
                }
            }
        }
        out
    }

    /// Counts by original owner, even for records made available to a new pairing.
    #[must_use]
    pub fn usage(&self) -> BTreeMap<String, RecordKindSummary> {
        self.usage_by_kind()
            .into_iter()
            .map(|(id, kinds)| {
                let sum = RecordKindSummary {
                    count: kinds.values().map(|k| k.count).sum(),
                    bytes: kinds.values().map(|k| k.bytes).sum(),
                };
                (id, sum)
            })
            .collect()
    }

    /// Inspect transfer scratch space without expiring anything.
    pub fn temporary_usage(&self) -> Result<RecordKindSummary, RemoteError> {
        self.temporary_records(false)
    }

    /// An explicit reset discards resumable transfers as well as stale ones.
    /// Drain active requests first and reject new ones until the reset finishes.
    pub fn clean_temporary(&self) -> Result<RecordKindSummary, RemoteError> {
        let _pause = self.gate.pause(Duration::from_secs(5)).map_err(|_| {
            RemoteError::RecordsBusy(
                "A transfer or backup is running. Try cleaning again when it finishes.".into(),
            )
        })?;
        self.temporary_records(true)
    }

    fn temporary_records(&self, remove: bool) -> Result<RecordKindSummary, RemoteError> {
        let _lock = self
            .op_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::host_folders::checked_directory(&self.root)?;
        let mut result = RecordKindSummary::default();
        for (area, marker) in [("staging", "upload.json"), ("exports", "index.json")] {
            walk_transfer_dirs(&self.root.join(area), |_, record| {
                if !regular_file(&record.join(marker)) {
                    return;
                }
                let size = folder_bytes(record);
                if !remove || fs::remove_dir_all(record).is_ok() {
                    result.count += 1;
                    result.bytes = result.bytes.saturating_add(size);
                }
            });
        }
        Ok(result)
    }

    /// Only a local host action can associate an old owner with a live pairing.
    /// Recheck after draining transfers, since the user may have left the dialog open.
    pub fn recover_device_records(
        &self,
        registry: &crate::DeviceRegistry,
        owner_id: &str,
        device_id: &str,
    ) -> Result<(), RemoteError> {
        require_owner(owner_id)?;
        let _pause = self
            .gate
            .pause(Duration::from_secs(10))
            .map_err(|e| RemoteError::RecordsBusy(e.0))?;
        if !self
            .kinds
            .values()
            .any(|kind| kind.summary(owner_id).count > 0)
        {
            return Err(RemoteError::InvalidInput(
                "These records are no longer available for recovery.".into(),
            ));
        }
        registry.attach_record_owner(owner_id, device_id)
    }

    /// A host-side deletion is for exactly one stored bundle, even when a
    /// new pairing also has access to records from a former computer.
    pub fn delete_indexed(
        &self,
        key: &ow_core::host_records::HostedKey,
    ) -> Result<bool, RemoteError> {
        require_owner(&key.owner)?;
        safe_record_id(&key.record)?;
        let _request = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        let _lock = self
            .op_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let kind = key.kind.name();
        let adapter = self
            .kinds
            .get(kind)
            .ok_or_else(|| RemoteError::InvalidInput("Unsupported record kind.".into()))?;
        if !adapter.remove(&key.owner, &key.record) {
            return Err(RemoteError::InvalidInput(
                "Could not remove this computer's stored record.".into(),
            ));
        }
        let exported = self.area_path("exports", &key.owner, kind, Some(&key.record))?;
        let _ = fs::remove_dir_all(exported);
        Ok(true)
    }

    /// Delete everything one computer keeps here.
    pub fn delete_owner(&self, owner: &str) -> Result<usize, RemoteError> {
        require_owner(owner)?;
        let _request = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        let _lock = self
            .op_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(self.kinds.values().map(|k| k.delete_all(owner)).sum())
    }

    fn check_room(
        &self,
        owners: &[String],
        dir: &Path,
        bytes: u64,
        received: u64,
    ) -> Result<(), RemoteError> {
        let limits = (self.limits)();
        let check = limits != StorageLimits::default() && received < bytes;
        let (mut own, mut all) = (0u64, 0u64);
        // A resume replaces its own staging folder in the accounting. Only
        // other interrupted uploads add to this record's declared size.
        visit_transfers(
            &self.root.join("staging"),
            dir,
            "upload.json",
            STAGING_TTL,
            |owner, path| {
                if check {
                    let used = folder_bytes(path);
                    all = all.saturating_add(used);
                    if owners.first().is_some_and(|device| device == owner) {
                        own = own.saturating_add(used);
                    }
                }
            },
        );
        if !check {
            return Ok(());
        }
        let usage = self.usage();
        for (owner, stored) in usage {
            all = all.saturating_add(stored.bytes);
            if owners.contains(&owner) {
                own = own.saturating_add(stored.bytes);
            }
        }
        let over = |limit: u64, used: u64| limit > 0 && used.saturating_add(bytes) > limit;
        if over(limits.per_computer, own) {
            return Err(storage_refusal(
                "The host's storage limit for this computer is reached.",
            ));
        }
        if over(limits.total, all) {
            return Err(storage_refusal(
                "The host's storage limit for paired computers is reached.",
            ));
        }
        Ok(())
    }

    /// Available for records on the host volume after the same reserve used by uploads.
    #[must_use]
    pub fn usable_free_bytes(&self) -> Option<u64> {
        self.free_bytes(&self.root)
            .map(|free| free.saturating_sub(FREE_SPACE_MARGIN))
    }

    fn free_bytes(&self, directory: &Path) -> Option<u64> {
        let existing = directory
            .ancestors()
            .map(|p| {
                if p.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    p
                }
            })
            .find(|p| p.is_dir())?;
        (self.available_space)(existing).ok()
    }

    fn check_space(
        &self,
        directory: &Path,
        needed: u64,
        client_folder: bool,
    ) -> Result<(), RemoteError> {
        // The user may have chosen a new save folder. Probe its existing
        // ancestor without creating a record or claiming ownership.
        let Some(free) = self.free_bytes(directory) else {
            // Like the Python host, require a staging-space reading but allow
            // a save folder on a volume that does not report free space.
            if client_folder {
                tracing::debug!("Could not check client save folder free space");
                return Ok(());
            }
            return Err(storage_refusal("Could not check free space on the host."));
        };
        if needed.saturating_add(FREE_SPACE_MARGIN) > free {
            let location = if client_folder {
                "in the client's save folder"
            } else {
                "on the host"
            };
            return Err(storage_refusal(format!(
                "Not enough free space {location} to keep this record ({} MB needed).",
                needed / (1024 * 1024)
            )));
        }
        Ok(())
    }

    /// Creates a store pre-configured with in-memory `"dictation"` and `"meeting"` adapters.
    #[must_use]
    pub fn in_memory(root: PathBuf) -> Self {
        let mut kinds: BTreeMap<String, Arc<dyn RecordKindAdapter>> = BTreeMap::new();
        kinds.insert("dictation".to_owned(), Arc::new(InMemoryRecordKind::new()));
        kinds.insert("meeting".to_owned(), Arc::new(InMemoryRecordKind::new()));
        Self::new(root, kinds, Arc::new(RecordGate::new()))
    }

    /// Returns a handle to the backup lock gate.
    #[must_use]
    pub fn gate(&self) -> Arc<RecordGate> {
        Arc::clone(&self.gate)
    }

    /// Computes summary counts across all configured record kinds for `device`.
    #[must_use]
    pub fn summary(&self, device: &PairedDevice) -> Value {
        let _lock = self
            .op_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owners = owner_ids(device);
        let mut out = Map::new();
        for (kind, adapter) in &self.kinds {
            let mut count = 0usize;
            let mut bytes = 0u64;
            for owner in &owners {
                let s = adapter.summary(owner);
                count += s.count;
                bytes += s.bytes;
            }
            out.insert(kind.clone(), json!({"count": count, "bytes": bytes}));
        }
        Value::Object(out)
    }

    /// Dispatches one `records_*` operation from a paired device.
    pub fn handle(
        &self,
        op: &str,
        header: &Value,
        payload: &[u8],
        device: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        let _req_guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        let _lock = self
            .op_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        require_owner(&device.id)?;
        let owners = owner_ids(device);
        let kind_str = header.get("kind").and_then(Value::as_str).unwrap_or("");
        let kind = safe_kind(kind_str)?;
        let adapter = self.kinds.get(&kind).ok_or_else(|| {
            RemoteError::InvalidInput("This record kind isn't supported on the host.".to_owned())
        })?;

        if op == "records_list" {
            let query = header
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(200)
                .collect::<String>();
            let limit = header
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let mut records = Vec::new();
            for owner in &owners {
                records.extend(adapter.list(owner, &query, limit));
            }
            records.sort_by(|a, b| record_timestamp(b).cmp(record_timestamp(a)));
            records.truncate(limit);
            return Ok(json!({"records": records}));
        }

        if op == "records_clear" {
            let mut removed = 0usize;
            for owner in &owners {
                removed += adapter.delete_all(owner);
                let exp_dir = self.area_path("exports", owner, &kind, None)?;
                let _ = fs::remove_dir_all(exp_dir);
            }
            return Ok(json!({"deleted": removed}));
        }

        let id_str = header
            .get("record_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let record_id = safe_record_id(id_str)?;
        let staging = self.area_path("staging", &device.id, &kind, Some(&record_id))?;

        match op {
            "records_put" => return self.put(&staging, header, payload),
            "records_abort" => {
                let _ = fs::remove_dir_all(&staging);
                return Ok(json!({}));
            }
            _ => {}
        }

        let mut owner = device.clone();
        for candidate in &owners {
            if adapter.owns(candidate, &record_id) {
                owner.id = candidate.clone();
                break;
            }
        }

        match op {
            "records_begin" => {
                let destination = adapter.destination(&owner.id, &record_id)?;
                self.begin(&staging, header, &owners, destination.as_deref())
            }
            "records_commit" => self.commit(&staging, &kind, &record_id, adapter.as_ref(), &owner),
            "records_stat" => Ok(json!({"stored": adapter.stored_files(&owner.id, &record_id)})),
            "records_open" => {
                let exported = self.area_path("exports", &owner.id, &kind, Some(&record_id))?;
                self.open(&exported, &owner.id, &record_id, adapter.as_ref())
            }
            "records_fetch" => {
                let exported = self.area_path("exports", &owner.id, &kind, Some(&record_id))?;
                self.fetch(&exported, header)
            }
            "records_delete_version" => {
                let rev =
                    safe_record_id(header.get("revision").and_then(Value::as_str).unwrap_or(""))?;
                let removed = adapter.remove_version(&owner.id, &record_id, &rev)?;
                if removed {
                    let exported = self.area_path("exports", &owner.id, &kind, Some(&record_id))?;
                    let _ = fs::remove_dir_all(exported);
                }
                Ok(json!({"deleted": removed}))
            }
            "records_delete" => {
                let removed = adapter.remove(&owner.id, &record_id);
                let exported = self.area_path("exports", &owner.id, &kind, Some(&record_id))?;
                let _ = fs::remove_dir_all(exported);
                Ok(json!({"deleted": removed}))
            }
            _ => Err(RemoteError::InvalidInput(
                "Unknown record operation.".to_owned(),
            )),
        }
    }

    fn area_path(
        &self,
        area: &str,
        owner: &str,
        kind: &str,
        record_id: Option<&str>,
    ) -> Result<PathBuf, RemoteError> {
        require_owner(owner)?;
        let mut p = self.root.join(area).join(owner).join(safe_kind(kind)?);
        if let Some(id) = record_id {
            p = p.join(safe_record_id(id)?);
        }
        Ok(p)
    }

    fn begin(
        &self,
        dir: &Path,
        header: &Value,
        owners: &[String],
        destination: Option<&Path>,
    ) -> Result<Value, RemoteError> {
        let count = parse_u64_range(header.get("files"), 1, MAX_RECORD_FILES, "file count")?;
        let bytes = parse_u64_range(header.get("bytes"), 0, MAX_RECORD_BYTES, "record size")?;
        crate::host_folders::checked_directory(dir)?;
        let manifest_path = dir.join("upload.json");

        let previous = read_json_object(&manifest_path).filter(|m| {
            m.get("files").and_then(Value::as_u64) == Some(count)
                && m.get("bytes").and_then(Value::as_u64) == Some(bytes)
        });
        let needs_reset = previous.is_none();
        let mut manifest = previous.unwrap_or_else(|| {
            json!({
                "files": count,
                "bytes": bytes,
                "declared": {},
                "done": []
            })
        });

        let mut received = Map::new();
        let mut received_bytes = 0u64;
        let mut done_list: Vec<Value> = Vec::new();
        let prev_done: Vec<String> = manifest
            .get("done")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        if let Some(declared) = manifest.get("declared").and_then(Value::as_object) {
            for (raw_name, info) in declared {
                let name = safe_name(raw_name)?;
                let expected_size =
                    parse_u64_range(info.get("size"), 0, MAX_RECORD_BYTES, "file size")?;
                let file_path = dir.join("files").join(&name);
                let mut actual = fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
                let was_done = prev_done.iter().any(|d| d == &name);
                if actual > expected_size || (was_done && actual != expected_size) {
                    let _ = fs::remove_file(&file_path);
                    actual = 0;
                } else if was_done {
                    done_list.push(Value::String(name.clone()));
                }
                received_bytes = received_bytes.saturating_add(actual);
                received.insert(name, json!(actual));
            }
        }
        self.check_room(owners, dir, bytes, received_bytes)?;
        let needed = bytes.saturating_sub(received_bytes);
        self.check_space(dir, needed, false)?;
        if let Some(parent) = destination.and_then(Path::parent) {
            crate::host_folders::checked_directory(parent)?;
            self.check_space(parent, needed, true)?;
        }
        if needs_reset {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir.join("files"))?;
        }
        manifest["done"] = Value::Array(done_list.clone());
        fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
        Ok(json!({"received": Value::Object(received), "done": Value::Array(done_list)}))
    }

    fn put(&self, dir: &Path, header: &Value, payload: &[u8]) -> Result<Value, RemoteError> {
        let name = safe_name(header.get("name").and_then(Value::as_str).unwrap_or(""))?;
        let max_size = if name == RECORD_MANIFEST_FILE {
            MAX_MANIFEST_BYTES
        } else {
            MAX_RECORD_BYTES
        };
        let size = parse_u64_range(header.get("size"), 0, max_size, "file size")?;
        let offset = parse_u64_range(header.get("offset"), 0, MAX_RECORD_BYTES, "offset")?;
        let hash = header.get("sha256").and_then(Value::as_str).unwrap_or("");
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(RemoteError::InvalidInput("Invalid file hash.".to_owned()));
        }
        if payload.len() > RECORD_CHUNK_BYTES {
            return Err(RemoteError::InvalidInput(
                "Record chunk is too large.".to_owned(),
            ));
        }

        let manifest_path = dir.join("upload.json");
        let mut manifest = read_json_object(&manifest_path)
            .ok_or_else(|| RemoteError::NotFound("Start the upload again.".to_owned()))?;
        let max_files = parse_u64_range(manifest.get("files"), 1, MAX_RECORD_FILES, "file count")?;
        let max_bytes = parse_u64_range(manifest.get("bytes"), 0, MAX_RECORD_BYTES, "record size")?;

        let entry_info = json!({"size": size, "sha256": hash});
        {
            let declared = manifest
                .get_mut("declared")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| RemoteError::NotFound("Start the upload again.".to_owned()))?;
            if let Some(existing) = declared.get(&name) {
                if existing != &entry_info {
                    return Err(RemoteError::InvalidInput(format!(
                        "{name} changed during the upload; start again."
                    )));
                }
            } else {
                let folded = name.to_ascii_lowercase();
                for other in declared.keys() {
                    let old = other.to_ascii_lowercase();
                    if folded == old
                        || folded.starts_with(&format!("{old}/"))
                        || old.starts_with(&format!("{folded}/"))
                    {
                        return Err(RemoteError::InvalidInput(
                            "A record contains conflicting file names.".to_owned(),
                        ));
                    }
                }
                if declared.len() as u64 >= max_files {
                    return Err(RemoteError::InvalidInput(
                        "More files than the record declared.".to_owned(),
                    ));
                }
                let current_total: u64 = declared
                    .values()
                    .filter_map(|v| v.get("size").and_then(Value::as_u64))
                    .sum();
                if current_total.saturating_add(size) > max_bytes {
                    return Err(RemoteError::InvalidInput(
                        "Files larger than the record declared.".to_owned(),
                    ));
                }
                declared.insert(name.clone(), entry_info);
            }
        }
        fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;

        let already_done = manifest
            .get("done")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(name.as_str())));
        if already_done {
            return Ok(json!({"received": size, "done": true}));
        }

        let file_path = dir.join("files").join(&name);
        let have = fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
        if offset != have {
            return Ok(json!({"received": have, "done": false, "resume": true}));
        }
        let received = have.saturating_add(payload.len() as u64);
        if received > size {
            return Err(RemoteError::InvalidInput(format!(
                "{name} is longer than declared."
            )));
        }
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file_path)?;
        f.write_all(payload)?;
        f.flush()?;

        if received < size {
            return Ok(json!({"received": received, "done": false}));
        }

        let actual_hash = sha256_file(&file_path)?;
        if actual_hash != hash {
            let _ = fs::remove_file(&file_path);
            return Err(RemoteError::InvalidInput(format!(
                "{name} arrived damaged; it will be sent again."
            )));
        }

        if let Some(done) = manifest.get_mut("done").and_then(Value::as_array_mut) {
            done.push(Value::String(name));
        }
        fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
        Ok(json!({"received": received, "done": true}))
    }

    fn commit(
        &self,
        dir: &Path,
        kind: &str,
        record_id: &str,
        adapter: &dyn RecordKindAdapter,
        owner: &PairedDevice,
    ) -> Result<Value, RemoteError> {
        let manifest_path = dir.join("upload.json");
        let manifest = read_json_object(&manifest_path).ok_or_else(|| {
            RemoteError::NotFound("Nothing was uploaded for this record.".to_owned())
        })?;
        let declared = manifest
            .get("declared")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                RemoteError::InvalidInput("The record's upload isn't complete.".to_owned())
            })?;
        let done = manifest
            .get("done")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                RemoteError::InvalidInput("The record's upload isn't complete.".to_owned())
            })?;
        let expected_files =
            parse_u64_range(manifest.get("files"), 1, MAX_RECORD_FILES, "file count")?;
        let expected_bytes =
            parse_u64_range(manifest.get("bytes"), 0, MAX_RECORD_BYTES, "record size")?;

        if done.len() != declared.len() || done.len() as u64 != expected_files {
            return Err(RemoteError::InvalidInput(
                "The record's upload isn't complete.".to_owned(),
            ));
        }
        let declared_total: u64 = declared
            .values()
            .filter_map(|v| v.get("size").and_then(Value::as_u64))
            .sum();
        if declared_total != expected_bytes {
            return Err(RemoteError::InvalidInput(
                "The record's size doesn't match what was declared.".to_owned(),
            ));
        }

        let files_dir = dir.join("files");
        for (raw_name, info) in declared {
            let name = safe_name(raw_name)?;
            let expected_hash = info.get("sha256").and_then(Value::as_str).unwrap_or("");
            let file_path = files_dir.join(&name);
            if !file_path.is_file() || sha256_file(&file_path)? != expected_hash {
                let _ = fs::remove_file(&file_path);
                return Err(RemoteError::InvalidInput(format!(
                    "{name} arrived damaged; it will be sent again."
                )));
            }
        }

        if !declared.contains_key(RECORD_MANIFEST_FILE) {
            return Err(RemoteError::InvalidInput(
                "The record has no record.json.".to_owned(),
            ));
        }
        let record = read_json_object(&files_dir.join(RECORD_MANIFEST_FILE)).ok_or_else(|| {
            RemoteError::InvalidInput(
                "The record's record.json is unreadable or for another kind of record.".to_owned(),
            )
        })?;
        if record.get("kind").and_then(Value::as_str) != Some(kind) {
            return Err(RemoteError::InvalidInput(
                "The record's record.json is unreadable or for another kind of record.".to_owned(),
            ));
        }

        let mut result = adapter.import_record(record_id, &files_dir, &record, owner)?;
        let _ = fs::remove_dir_all(dir);
        if !result.is_object() {
            result = json!({});
        }
        result["stored"] = Value::Bool(true);
        Ok(result)
    }

    fn open(
        &self,
        dir: &Path,
        owner_id: &str,
        record_id: &str,
        adapter: &dyn RecordKindAdapter,
    ) -> Result<Value, RemoteError> {
        visit_transfers(
            &self.root.join("exports"),
            dir,
            "index.json",
            EXPORT_TTL,
            |_, _| {},
        );
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir)?;
        let files = match adapter.export_record(owner_id, record_id, dir) {
            Ok(f) => f,
            Err(err) => {
                let _ = fs::remove_dir_all(dir);
                return Err(err);
            }
        };

        let mut index = Map::new();
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        for (raw_name, path) in files {
            let name = safe_name(&raw_name)?;
            let size = fs::metadata(&path)?.len();
            total_bytes = total_bytes.saturating_add(size);
            index.insert(
                name.clone(),
                Value::String(path.to_string_lossy().into_owned()),
            );
            let entry = json!({"name": name, "size": size});
            if name == RECORD_MANIFEST_FILE {
                entries.insert(0, entry);
            } else {
                entries.push(entry);
            }
        }
        fs::write(
            dir.join("index.json"),
            serde_json::to_vec(&Value::Object(index))?,
        )?;
        Ok(json!({"files": entries, "bytes": total_bytes}))
    }

    fn fetch(&self, dir: &Path, header: &Value) -> Result<Value, RemoteError> {
        let name = safe_name(header.get("name").and_then(Value::as_str).unwrap_or(""))?;
        let offset = parse_u64_range(header.get("offset"), 0, MAX_RECORD_BYTES, "offset")?;
        let marker = dir.join("index.json");
        let index = read_json_object(&marker).ok_or_else(|| {
            RemoteError::NotFound("Open the record again; its export has expired.".to_owned())
        })?;
        let file_str = index.get(&name).and_then(Value::as_str).unwrap_or("");
        let file_path = PathBuf::from(file_str);
        if file_str.is_empty() || !file_path.is_file() {
            return Err(RemoteError::NotFound(format!(
                "{name} isn't part of this record anymore."
            )));
        }
        if regular_file(&marker)
            && let Ok(file) = fs::File::options().write(true).open(&marker)
        {
            let _ = file.set_modified(SystemTime::now());
        }
        let size = fs::metadata(&file_path)?.len();
        let mut f = fs::File::open(&file_path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; RECORD_CHUNK_BYTES];
        let got = f.read(&mut buf)?;
        buf.truncate(got);
        Ok(json!({
            "data": BASE64_STANDARD.encode(&buf),
            "offset": offset,
            "size": size,
            "eof": offset.saturating_add(got as u64) >= size
        }))
    }
}

/// Visit only the store's ordinary owner/kind/record folders. Uploads
/// rewrite their manifest on every chunk and downloads touch their index.
/// The caller holds the operation lock throughout pruning and admission.
fn visit_transfers(
    area: &Path,
    keep: &Path,
    marker: &str,
    ttl: Duration,
    mut visit: impl FnMut(&str, &Path),
) {
    walk_transfer_dirs(area, |owner, record| {
        if record == keep
            || (cfg!(windows) && record.as_os_str().eq_ignore_ascii_case(keep.as_os_str()))
        {
            return;
        }
        let path = record.join(marker);
        let expired = regular_file(&path)
            && path
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age > ttl);
        if !expired || fs::remove_dir_all(record).is_err() {
            visit(owner, record);
        }
    });
}

fn walk_transfer_dirs(area: &Path, mut visit: impl FnMut(&str, &Path)) {
    fn folders(root: &Path) -> impl Iterator<Item = (String, PathBuf)> {
        fs::read_dir(root)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                if !plain_path(&path, true) {
                    return None;
                }
                Some((entry.file_name().into_string().ok()?, path))
            })
    }
    if !plain_path(area, true) {
        return;
    }
    for (owner, device) in folders(area) {
        if require_owner(&owner).is_err() {
            continue;
        }
        for (kind, directory) in folders(&device) {
            if safe_kind(&kind).is_err() {
                continue;
            }
            for (id, record) in folders(&directory) {
                if valid_record_id(&id) {
                    visit(&owner, &record);
                }
            }
        }
    }
}

fn owner_ids(device: &PairedDevice) -> Vec<String> {
    let mut out = vec![device.id.clone()];
    for extra in &device.record_owner_ids {
        if !out.contains(extra) {
            out.push(extra.clone());
        }
    }
    out
}

pub(crate) fn record_timestamp(item: &Value) -> &str {
    item.get("timestamp")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("started_at").and_then(Value::as_str))
        .unwrap_or("")
}

fn parse_u64_range(
    val: Option<&Value>,
    min: u64,
    max: u64,
    label: &str,
) -> Result<u64, RemoteError> {
    if let Some(n) = val.and_then(Value::as_u64)
        && n >= min
        && n <= max
    {
        return Ok(n);
    }
    Err(RemoteError::InvalidInput(format!("Invalid {label}.")))
}

pub(crate) fn read_json_object(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let data = fs::read(path).ok()?;
    let val: Value = serde_json::from_slice(&data).ok()?;
    val.is_object().then_some(val)
}

/// Computes lowercase hex SHA-256 of a byte slice.
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> String {
    hex_encode_lower(&Sha256::digest(data))
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, RemoteError> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode_lower(&hasher.finalize()))
}

// ---------------------------------------------------------------------------
// ManualRecordSync (`a17-retention`, `a17-backup-transfer`, `a18-records-transfer-by-hand`)
// ---------------------------------------------------------------------------

/// A manual record payload prepared by the user for explicit upload to a paired host.
#[derive(Debug, Clone)]
pub struct ManualRecordPayload {
    pub kind: String,
    pub record_id: String,
    pub manifest: Value,
    pub attachments: BTreeMap<String, Vec<u8>>,
    pub(crate) paths: BTreeMap<String, PathBuf>,
}

/// Result of a manual bring-back operation (`a17-retention`: dictations only).
#[derive(Debug, Clone, PartialEq)]
pub struct BroughtBackRecord {
    pub record_id: String,
    pub manifest: Value,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Client-side coordinator for explicit, user-initiated record sharing.
///
/// Enforces `a17-retention`, `a17-backup-transfer`, and `a18-records-transfer-by-hand`:
/// - Never enqueues or replays transfers automatically on reconnect (`manual_transfers() == true`).
/// - Requires explicit selection of each record and `include_audio` for meetings.
/// - Holds a [`RecordGate`] that desktop backup pauses; transfers fail with [`RecordsBusy`] while
///   paused and can be retried once the backup releases the gate.
/// - `bring_back_dictations` fetches dictations only (meetings are shared as copies).
pub struct ManualRecordSync {
    pub(crate) options: crate::RemoteConnectOptions,
    pub(crate) browser: crate::record_browser::BrowserState,
    pub(crate) gate: Arc<RecordGate>,
}

impl Default for ManualRecordSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualRecordSync {
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(crate::RemoteConnectOptions::default())
    }

    #[must_use]
    pub fn with_options(options: crate::RemoteConnectOptions) -> Self {
        Self {
            options,
            browser: Default::default(),
            gate: Arc::new(RecordGate::new()),
        }
    }

    /// Always `true` per `a18-records-transfer-by-hand`.
    #[must_use]
    pub const fn manual_transfers(&self) -> bool {
        true
    }

    /// Acquires the backup lock gate so no manual transfers run during a backup.
    pub fn pause_for_backup(&self, timeout: Duration) -> Result<BackupPauseGuard<'_>, RecordsBusy> {
        self.gate.pause(timeout)
    }

    /// Builds a validated manual upload bundle for a dictation or finished meeting.
    ///
    /// For `"meeting"` records, audio attachments (`*.wav`, `*.mp3`, `*.flac`, `*.m4a`, `*.ogg`)
    /// are stripped unless `include_audio` is explicitly `true`.
    pub fn prepare_manual_upload(
        &self,
        kind: &str,
        record_id: &str,
        mut manifest: Value,
        attachments: BTreeMap<String, Vec<u8>>,
        include_audio: bool,
    ) -> Result<ManualRecordPayload, RemoteError> {
        let _guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        let kind = safe_kind(kind)?;
        let record_id = safe_record_id(record_id)?;
        if let Some(obj) = manifest.as_object_mut() {
            obj.insert("kind".to_owned(), Value::String(kind.clone()));
            obj.insert("id".to_owned(), Value::String(record_id.clone()));
        } else {
            return Err(RemoteError::InvalidInput(
                "Record manifest must be a JSON object.".to_owned(),
            ));
        }

        if kind == "meeting"
            && let Some(files) = manifest.get_mut("files").and_then(Value::as_object_mut)
        {
            files.retain(|name, _| include_attachment(&kind, name, include_audio));
        }
        let mut filtered = BTreeMap::new();
        for (name, bytes) in attachments {
            let safe = safe_name(&name)?;
            if !include_attachment(&kind, &safe, include_audio) {
                continue;
            }
            filtered.insert(safe, bytes);
        }

        Ok(ManualRecordPayload {
            kind,
            record_id,
            manifest,
            attachments: filtered,
            paths: BTreeMap::new(),
        })
    }

    /// File-backed attachments are read one chunk at a time, even for large sessions.
    pub fn prepare_file_upload(
        &self,
        kind: &str,
        record_id: &str,
        manifest: Value,
        paths: BTreeMap<String, PathBuf>,
        include_audio: bool,
    ) -> Result<ManualRecordPayload, RemoteError> {
        let mut record =
            self.prepare_manual_upload(kind, record_id, manifest, BTreeMap::new(), include_audio)?;
        for (name, path) in paths {
            let name = safe_name(&name)?;
            if !include_attachment(kind, &name, include_audio) {
                continue;
            }
            if name == RECORD_MANIFEST_FILE || !regular_file(&path) {
                return Err(RemoteError::InvalidInput(format!(
                    "Invalid record attachment {name}."
                )));
            }
            record.paths.insert(name, path);
        }
        Ok(record)
    }

    /// Uploads a prepared manual record over an authenticated [`crate::client::RemoteConnection`].
    pub async fn upload_over_connection(
        &self,
        conn: &crate::client::RemoteConnection,
        payload: &ManualRecordPayload,
    ) -> Result<Value, RemoteError> {
        let _guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;

        crate::record_upload::upload(conn, payload).await
    }

    /// Brings back all dictations stored on the host for this paired device (`a17-retention`:
    /// dictations only; meetings remain local copies and are never brought back).
    pub async fn bring_back_dictations(
        &self,
        conn: &crate::client::RemoteConnection,
    ) -> Result<Vec<BroughtBackRecord>, RemoteError> {
        let _guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;

        crate::record_download::collect(conn).await
    }

    /// Skip local history before opening the remote record. The recording is
    /// retained only after the caller successfully inserts the history row.
    pub async fn restore_missing_dictations(
        &self,
        conn: &crate::RemoteConnection,
        recordings: &Path,
        exists: impl Fn(&str) -> Result<bool, RemoteError>,
        save: impl FnMut(&str, &Value, Option<&Path>) -> Result<(), RemoteError>,
    ) -> Result<(), RemoteError> {
        let _guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        crate::record_download::restore(conn, recordings, exists, save).await
    }
}

/// Avoid following symbolic links or directory junctions in a record.
pub(crate) fn plain_path(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        } // FILE_ATTRIBUTE_REPARSE_POINT
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

pub(crate) fn regular_file(path: &Path) -> bool {
    plain_path(path, false)
}

fn include_attachment(kind: &str, name: &str, include_audio: bool) -> bool {
    if kind == "meeting" && name.to_ascii_lowercase().ends_with(".png") {
        return include_audio
            && ow_core::meeting_screenshots::MeetingScreenshot::from_member(name).is_some();
    }
    include_audio || !is_audio_attachment(name)
}

fn is_audio_attachment(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".wav")
        || lower.ends_with(".mp3")
        || lower.ends_with(".flac")
        || lower.ends_with(".m4a")
        || lower.ends_with(".ogg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_gate_blocks_transfers_and_releases_on_drop() {
        let gate = RecordGate::new();
        {
            let _pause = gate.pause(Duration::from_millis(50)).expect("pause");
            assert!(gate.is_paused());
            assert!(gate.request().is_err());
        }
        assert!(!gate.is_paused());
        assert!(gate.request().is_ok());
    }

    #[test]
    fn path_validation_blocks_traversal_and_windows_device_names() {
        assert!(safe_name("record.json").is_ok());
        assert!(safe_name("audio/clip_01.wav").is_ok());
        assert!(safe_name("../secret.txt").is_err());
        assert!(safe_name("CON.txt").is_err());
        assert!(safe_name("a/b/c/d/e.txt").is_err());
        assert!(safe_record_id("rec_123-abc").is_ok());
        assert!(safe_record_id("../bad").is_err());
        assert!(safe_record_id("NUL").is_err());
        assert!(safe_kind("dictation").is_ok());
        assert!(safe_kind("meeting").is_ok());
        assert!(safe_kind("walkthrough").is_ok());
        assert!(safe_kind("other").is_err());
        assert!(safe_kind("../walkthrough").is_err());
    }

    fn laptop(id: &str) -> PairedDevice {
        PairedDevice {
            id: id.into(),
            name: "Laptop".into(),
            token_sha256: "0".repeat(64),
            paired_at: "2026-12-14T00:00:00+00:00".into(),
            last_seen: "2026-12-14T00:00:00+00:00".into(),
            via: "code".into(),
            paired_name: None,
            record_owner_ids: vec![],
        }
    }

    fn upload(
        store: &HostRecordStore,
        device: &PairedDevice,
        id: &str,
        files: &[(&str, &[u8])],
    ) -> Result<Value, RemoteError> {
        let bytes: usize = files.iter().map(|(_, data)| data.len()).sum();
        let record = json!({"kind": "dictation", "record_id": id});
        let with = |extra: Value| {
            let mut header = record.clone();
            for (k, v) in extra.as_object().unwrap() {
                header[k] = v.clone();
            }
            header
        };
        let begin = with(json!({"files": files.len(), "bytes": bytes}));
        store.handle("records_begin", &begin, &[], device)?;
        for (name, data) in files {
            let put = with(json!({
                "name": name, "size": data.len(), "offset": 0, "sha256": sha256_bytes(data),
            }));
            store.handle("records_put", &put, data, device)?;
        }
        store.handle("records_commit", &record, &[], device)
    }

    #[test]
    fn records_survive_a_restart_and_stay_with_their_owner() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manifest = br#"{"kind":"dictation","text":"Hello","timestamp":"2026-12-14T10:00:00Z"}"#;
        let files: [(&str, &[u8]); 2] = [("record.json", manifest), ("audio/clip.wav", b"RIFF")];
        {
            let store = HostRecordStore::on_disk(tmp.path().to_path_buf());
            upload(&store, &laptop("dev1"), "r1", &files).expect("upload");
            // Sending it again replaces it.
            upload(&store, &laptop("dev1"), "r1", &files).expect("again");
        }
        let store = HostRecordStore::on_disk(tmp.path().to_path_buf());
        let list = json!({"kind": "dictation"});
        let found = store
            .handle("records_list", &list, &[], &laptop("dev1"))
            .unwrap();
        assert_eq!(found["records"].as_array().unwrap().len(), 1);
        assert_eq!(found["records"][0]["origin_device_name"], "Laptop");
        let other = store
            .handle("records_list", &list, &[], &laptop("dev2"))
            .unwrap();
        assert_eq!(other["records"], json!([]));

        let one =
            json!({"kind": "dictation", "record_id": "r1", "name": "audio/clip.wav", "offset": 0});
        let open = store
            .handle("records_open", &one, &[], &laptop("dev1"))
            .unwrap();
        assert_eq!(open["files"].as_array().unwrap().len(), 2);
        let audio = store
            .handle("records_fetch", &one, &[], &laptop("dev1"))
            .unwrap();
        assert_eq!(audio["data"], BASE64_STANDARD.encode(b"RIFF"));
        assert!(
            store
                .handle("records_open", &one, &[], &laptop("dev2"))
                .is_err()
        );

        assert_eq!(store.usage()["dev1"].count, 1);
        assert_eq!(store.delete_owner("dev1").unwrap(), 1);
        assert!(store.usage().is_empty());
        assert!(store.delete_owner("../dev1").is_err());
    }

    #[test]
    fn interrupted_uploads_count_against_both_limits_without_double_charging_a_resume() {
        let tmp = tempfile::tempdir().unwrap();
        let store = HostRecordStore::on_disk(tmp.path().to_owned()).with_limits(|| StorageLimits {
            total: 5400,
            per_computer: 4096,
        });
        let begin = |who: &str, id: &str, bytes: usize| {
            store.handle(
                "records_begin",
                &json!({"kind":"meeting","record_id":id,"files":1,"bytes":bytes}),
                &[],
                &laptop(who),
            )
        };
        let data = vec![1; 4000];
        begin("one", "first", data.len()).unwrap();
        let chunk = json!({"kind":"meeting","record_id":"first","name":"audio/clip.wav",
            "offset":0, "size":data.len(),"sha256":sha256_bytes(&data)});
        store
            .handle("records_put", &chunk, &data[..1800], &laptop("one"))
            .unwrap();
        let own = begin("one", "second", 2500).unwrap_err();
        assert!(own.to_string().contains("this computer"));
        assert!(matches!(own, RemoteError::Request { code: None, .. }));
        let total = begin("two", "second", 4000).unwrap_err();
        assert!(total.to_string().contains("paired computers"));
        assert!(matches!(total, RemoteError::Request { code: None, .. }));
        // A rejected replacement leaves the original upload resumable.
        assert!(begin("one", "first", 4200).is_err());
        let resume = begin("one", "first", data.len()).unwrap();
        assert_eq!(resume["received"]["audio/clip.wav"], 1800);
        store
            .handle("records_abort", &chunk, &[], &laptop("one"))
            .unwrap();
        begin("two", "second", 4000).unwrap();
    }

    fn age_marker(path: &Path, age: Duration) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[test]
    fn a_fully_staged_record_can_finish_after_the_storage_limit_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = HostRecordStore::on_disk(tmp.path().to_owned());
        let device = laptop("one");
        let file = br#"{"kind":"dictation","text":"Hello"}"#;
        let begin = json!({"kind":"dictation","record_id":"complete","files":1,"bytes":file.len()});
        store.handle("records_begin", &begin, &[], &device).unwrap();
        let chunk = json!({"kind":"dictation","record_id":"complete","name":"record.json",
            "offset":0,"size":file.len(),"sha256":sha256_bytes(file)});
        store.handle("records_put", &chunk, file, &device).unwrap();
        let limited = store.with_limits(|| StorageLimits {
            total: 1,
            per_computer: 1,
        });
        let resume = limited
            .handle("records_begin", &begin, &[], &device)
            .unwrap();
        assert_eq!(resume["done"], json!(["record.json"]));
        limited
            .handle("records_commit", &begin, &[], &device)
            .unwrap();
    }

    #[test]
    fn resuming_an_old_upload_keeps_it_and_prunes_only_abandoned_transfers() {
        let tmp = tempfile::tempdir().unwrap();
        let store = HostRecordStore::in_memory(tmp.path().to_owned());
        let begin = |id: &str| {
            store
                .handle(
                    "records_begin",
                    &json!({"kind":"dictation","record_id":id,"files":1,"bytes":100}),
                    &[],
                    &laptop("one"),
                )
                .unwrap()
        };
        for id in ["resume", "old", "recent"] {
            begin(id);
        }
        let chunk = json!({"kind":"dictation","record_id":"resume","name":"record.json",
            "offset":0, "size":100,"sha256":sha256_bytes(&[1;100])});
        store
            .handle("records_put", &chunk, &[1; 55], &laptop("one"))
            .unwrap();
        let root = tmp.path().join("staging/one/dictation");
        for id in ["resume", "old"] {
            age_marker(
                &root.join(id).join("upload.json"),
                STAGING_TTL + Duration::from_secs(60),
            );
        }
        assert_eq!(begin("resume")["received"]["record.json"], 55);
        assert!(root.join("recent").is_dir());
        assert!(!root.join("old").exists());
    }

    #[test]
    fn fetch_refreshes_an_export_and_open_expires_unused_exports_only() {
        let tmp = tempfile::tempdir().unwrap();
        let store = HostRecordStore::in_memory(tmp.path().to_owned());
        let dev = laptop("one");
        let header =
            |id: &str| json!({"kind":"dictation","record_id":id,"name":"record.json","offset":0});
        for id in ["active", "old", "other"] {
            upload(
                &store,
                &dev,
                id,
                &[("record.json", br#"{"kind":"dictation"}"#)],
            )
            .unwrap();
            store
                .handle("records_open", &header(id), &[], &dev)
                .unwrap();
        }
        let root = tmp.path().join("exports/one/dictation");
        for id in ["active", "old"] {
            age_marker(
                &root.join(id).join("index.json"),
                EXPORT_TTL + Duration::from_secs(60),
            );
        }
        store
            .handle("records_fetch", &header("active"), &[], &dev)
            .unwrap();
        store
            .handle("records_open", &header("other"), &[], &dev)
            .unwrap();
        store
            .handle("records_fetch", &header("active"), &[], &dev)
            .unwrap();
        assert!(
            store
                .handle("records_fetch", &header("old"), &[], &dev)
                .is_err()
        );
        // Expiration only retires a download snapshot, never the stored record.
        store
            .handle("records_open", &header("old"), &[], &dev)
            .unwrap();
    }

    #[test]
    fn uploads_over_a_limit_are_refused_before_they_start() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store =
            HostRecordStore::on_disk(tmp.path().to_path_buf()).with_limits(|| StorageLimits {
                total: 900,
                per_computer: 500,
            });
        let record = |size: usize| {
            json!({"kind": "dictation", "text": "x".repeat(size)})
                .to_string()
                .into_bytes()
        };
        let send = |device: &str, id: &str, size: usize| {
            let data = record(size);
            upload(
                &store,
                &laptop(device),
                id,
                &[("record.json", data.as_slice())],
            )
        };
        send("a", "r1", 200).unwrap();
        let err = send("a", "r2", 200).unwrap_err().to_string();
        assert!(err.contains("this computer"), "{err}");
        send("b", "r1", 200).unwrap();
        let err = send("c", "r1", 300).unwrap_err().to_string();
        assert!(err.contains("paired computers"), "{err}");
    }

    #[test]
    fn host_record_store_upload_commit_list_open_fetch_delete() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = HostRecordStore::in_memory(tmp.path().to_path_buf());
        let dev = PairedDevice {
            id: "dev1".into(),
            name: "Laptop".into(),
            token_sha256: "0".repeat(64),
            paired_at: "2026-12-14T00:00:00+00:00".into(),
            last_seen: "2026-12-14T00:00:00+00:00".into(),
            via: "code".into(),
            paired_name: None,
            record_owner_ids: vec![],
        };

        let manifest = serde_json::to_vec(&json!({
            "kind": "dictation",
            "id": "r1",
            "text": "Hello record",
            "timestamp": "2026-12-14T10:00:00+00:00"
        }))
        .unwrap();
        let hash = sha256_bytes(&manifest);

        store
            .handle(
                "records_begin",
                &json!({"kind": "dictation", "record_id": "r1", "files": 1, "bytes": manifest.len()}),
                &[],
                &dev,
            )
            .expect("begin");
        store
            .handle(
                "records_put",
                &json!({
                    "kind": "dictation",
                    "record_id": "r1",
                    "name": "record.json",
                    "size": manifest.len(),
                    "offset": 0,
                    "sha256": hash
                }),
                &manifest,
                &dev,
            )
            .expect("put");
        let committed = store
            .handle(
                "records_commit",
                &json!({"kind": "dictation", "record_id": "r1"}),
                &[],
                &dev,
            )
            .expect("commit");
        assert_eq!(committed["stored"], true);

        let listed = store
            .handle(
                "records_list",
                &json!({"kind": "dictation", "query": "Hello", "limit": 10}),
                &[],
                &dev,
            )
            .expect("list");
        assert_eq!(listed["records"].as_array().unwrap().len(), 1);

        let opened = store
            .handle(
                "records_open",
                &json!({"kind": "dictation", "record_id": "r1"}),
                &[],
                &dev,
            )
            .expect("open");
        assert_eq!(opened["files"].as_array().unwrap().len(), 1);

        let fetched = store
            .handle(
                "records_fetch",
                &json!({"kind": "dictation", "record_id": "r1", "name": "record.json", "offset": 0}),
                &[],
                &dev,
            )
            .expect("fetch");
        assert_eq!(fetched["eof"], true);

        // Pausing the backup gate causes new operations to fail with RecordsBusy.
        let gate = store.gate();
        let _pause = gate.pause(Duration::from_millis(50)).expect("pause");
        assert!(matches!(
            store.handle("records_list", &json!({"kind": "dictation"}), &[], &dev),
            Err(RemoteError::RecordsBusy(_))
        ));
    }

    #[test]
    fn meeting_share_strips_audio_unless_explicitly_included() {
        let sync = ManualRecordSync::new();
        assert!(sync.manual_transfers());
        let mut files = BTreeMap::new();
        files.insert("notes.md".into(), b"# Notes".to_vec());
        files.insert("meeting.wav".into(), b"RIFF".to_vec());
        let screenshot = format!("audio/snap-000003723-{}.png", "a".repeat(32));
        files.insert(screenshot.clone(), vec![]);
        files.insert("audio/private.png".into(), vec![]);
        let manifest =
            json!({"title": "Sync", "files": {(screenshot.clone()): 0, "audio/private.png":0}});

        let without_audio = sync
            .prepare_manual_upload("meeting", "m1", manifest.clone(), files.clone(), false)
            .expect("prepare without audio");
        assert!(without_audio.attachments.contains_key("notes.md"));
        assert!(!without_audio.attachments.contains_key("meeting.wav"));
        assert!(!without_audio.attachments.contains_key(&screenshot));
        assert_eq!(without_audio.manifest["files"], json!({}));

        let with_audio = sync
            .prepare_manual_upload("meeting", "m1", manifest, files, true)
            .expect("prepare with audio");
        assert!(with_audio.attachments.contains_key("meeting.wav"));
        assert!(with_audio.attachments.contains_key(&screenshot));
        assert!(!with_audio.attachments.contains_key("audio/private.png"));
        assert_eq!(with_audio.manifest["files"], json!({(screenshot): 0}));
    }
}
