//! Paired-device registry, 6-digit code pairing, and deterministic SAS approval pairing state
//! machines.

use std::collections::BTreeMap;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::RemoteError;
use crate::discovery::{allowed_sender, is_tailscale_address};
use crate::wire::{
    DEFAULT_PORT, PAIRING_NONCE_BYTES, clean_name, constant_time_eq, format_address, format_sas,
    hex_encode_upper, pairing_commitment, pairing_sas, token_digest,
};

/// Default TTL for code pairing (5 minutes).
pub const DEFAULT_CODE_PAIRING_TTL: Duration = Duration::from_secs(300);

/// Maximum wrong code attempts before code pairing automatically closes.
pub const MAX_CODE_WRONG_ATTEMPTS: usize = 5;

/// Default TTL for an owner-approval pairing request once the SAS is shown (120 seconds).
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// Rate-limit window for incoming approval pairing requests per sender IP (10 minutes).
pub const APPROVAL_RATE_WINDOW: Duration = Duration::from_secs(600);

/// Maximum incoming approval pairing requests per sender IP per [`APPROVAL_RATE_WINDOW`].
pub const MAX_APPROVAL_REQUESTS_PER_WINDOW: usize = 4;

/// A paired client device stored in the host's device registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    pub token_sha256: String,
    pub paired_at: String,
    pub last_seen: String,
    pub via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub record_owner_ids: Vec<String>,
}

/// Default OS credential name for the paired remote engine token (`a17-39`).
pub const TOKEN_CREDENTIAL: &str = "OPENWHISPER_REMOTE_ENGINE_TOKEN";

/// Valid pairing routes stored in `remote_engine_client.via`.
pub const PAIRING_ROUTES: &[&str] = &["code", "tailscale", "approval"];

/// Valid record storage locations stored in `remote_records_location`.
pub const RECORD_LOCATIONS: &[&str] = &["local", "host", "both"];

/// Client-side saved pairing record (`remote_engine_client`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientPairing {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub host_name: String,
    pub device_id: String,
    pub paired_at: String,
    #[serde(default)]
    pub alternates: Vec<String>,
    #[serde(default)]
    pub via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_name: Option<String>,
}

impl ClientPairing {
    /// Returns `true` if the user locally renamed this paired host (`paired_name` holds the
    /// original host-reported name).
    #[must_use]
    pub fn renamed(&self) -> bool {
        self.paired_name.as_deref().is_some_and(|p| !p.is_empty())
    }

    /// Returns the preferred display name for the paired host.
    ///
    /// Per `A17-41`, when the user has renamed this host locally (`self.renamed()`), the local
    /// `host_name` takes precedence over `reported_name`.
    #[must_use]
    pub fn name_for(&self, reported_name: &str) -> String {
        if self.renamed() {
            return self.host_name.clone();
        }
        let trimmed = reported_name.trim();
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else if !self.host_name.is_empty() {
            self.host_name.clone()
        } else {
            self.host.clone()
        }
    }

    /// Returns the formatted `host:port` (or `[ipv6]:port`) address string.
    #[must_use]
    pub fn address(&self) -> String {
        format_address(&self.host, self.port)
    }

    /// Returns `true` if the primary host address is a Tailscale address.
    #[must_use]
    pub fn over_tailscale(&self) -> bool {
        is_tailscale_address(&self.host)
    }

    /// Returns the first Tailscale alternate address when the primary address is not Tailscale,
    /// or `""` otherwise.
    #[must_use]
    pub fn tailscale_fallback(&self) -> String {
        if self.over_tailscale() {
            return String::new();
        }
        self.alternates
            .iter()
            .find(|alt| is_tailscale_address(alt))
            .cloned()
            .unwrap_or_default()
    }

    /// Compares pairing identity only (`fingerprint`, `device_id`, `paired_at`, `via`), ignoring
    /// moved addresses, port, and local rename (`A17-64`).
    #[must_use]
    pub fn same_pairing(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
            && self.device_id == other.device_id
            && self.paired_at == other.paired_at
            && self.via == other.via
    }

    /// Returns de-duplicated candidate host addresses in priority order (`host` followed by
    /// `alternates`).
    #[must_use]
    pub fn candidate_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.host.is_empty() {
            out.push(self.host.clone());
        }
        for alt in &self.alternates {
            if !alt.is_empty() && !out.contains(alt) {
                out.push(alt.clone());
            }
        }
        out
    }

    /// Updates `alternates` from the host's advertised addresses, keeping de-duplicated entries
    /// other than `self.host`.
    pub fn remember_host_addresses(&mut self, addresses: &[String]) {
        let mut alts = Vec::new();
        for addr in addresses {
            let trimmed = addr.trim();
            if !trimmed.is_empty() && trimmed != self.host && !alts.contains(&trimmed.to_owned()) {
                alts.push(trimmed.to_owned());
            }
        }
        self.alternates = alts;
    }
}

/// Loads and validates a saved [`ClientPairing`] from a settings JSON object
/// (`settings["remote_engine_client"]`), matching `services/remote_asr/settings.py`.
#[must_use]
pub fn load_client_pairing(settings: &Value) -> Option<ClientPairing> {
    let raw = settings.get("remote_engine_client")?.as_object()?;
    let host = raw.get("host").and_then(Value::as_str)?;
    if host.is_empty() {
        return None;
    }
    let fingerprint = raw.get("fingerprint").and_then(Value::as_str)?;
    if fingerprint.is_empty() {
        return None;
    }

    let port: u16 = match raw.get("port") {
        None => DEFAULT_PORT,
        Some(Value::Bool(_)) => return None,
        Some(Value::Number(n)) => {
            let v = if let Some(i) = n.as_i64() {
                i
            } else {
                let f = n.as_f64()?;
                if f.is_finite() {
                    f.trunc() as i64
                } else {
                    return None;
                }
            };
            if !(1..=65535).contains(&v) {
                return None;
            }
            v as u16
        }
        Some(Value::String(s)) => {
            let v = s.trim().parse::<i64>().ok()?;
            if !(1..=65535).contains(&v) {
                return None;
            }
            v as u16
        }
        Some(_) => return None,
    };

    let host_name = raw
        .get("host_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(host)
        .to_owned();
    let device_id = raw
        .get("device_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let paired_at = raw
        .get("paired_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let via = raw
        .get("via")
        .and_then(Value::as_str)
        .filter(|v| PAIRING_ROUTES.contains(v))
        .unwrap_or("code")
        .to_owned();

    let mut alternates = Vec::new();
    if let Some(arr) = raw.get("alternates").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && !s.is_empty()
                && s != host
                && !alternates.iter().any(|existing| existing == s)
            {
                alternates.push(s.to_owned());
            }
        }
    }

    let paired_name = raw
        .get("paired_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Some(ClientPairing {
        host: host.to_owned(),
        port,
        fingerprint: fingerprint.to_owned(),
        host_name,
        device_id,
        paired_at,
        alternates,
        via,
        paired_name,
    })
}

/// Updates a saved [`ClientPairing`] after reaching the host at `reached:port` with advertised
/// `listed` addresses (`A17-40`).
///
/// Returns `None` if `saved` is `None` or the fingerprint does not match (case-insensitively).
/// Otherwise returns `Some((updated_pairing, changed))` where `changed == false` means nothing
/// changed and no settings write is needed.
#[must_use]
pub fn remember_host_addresses_for_pairing(
    saved: Option<&ClientPairing>,
    fingerprint: &str,
    reached: &str,
    port: u16,
    listed: &[String],
) -> Option<(ClientPairing, bool)> {
    let pairing = saved?;
    if fingerprint.is_empty() || !pairing.fingerprint.eq_ignore_ascii_case(fingerprint) {
        return None;
    }

    let mut clean_listed: Vec<String> = Vec::new();
    for item in listed {
        if !item.is_empty() && !clean_listed.contains(item) {
            clean_listed.push(item.clone());
        }
    }

    let new_host = if reached == pairing.host {
        pairing.host.clone()
    } else if pairing.host.parse::<IpAddr>().is_ok() && !clean_listed.contains(&pairing.host) {
        clean_listed
            .iter()
            .find(|addr| !is_tailscale_address(addr))
            .cloned()
            .unwrap_or_else(|| {
                if !reached.is_empty() {
                    reached.to_owned()
                } else {
                    pairing.host.clone()
                }
            })
    } else {
        pairing.host.clone()
    };

    let new_port = if port > 0 { port } else { pairing.port };

    let listed_has_tailscale = clean_listed.iter().any(|a| is_tailscale_address(a));
    let mut candidates: Vec<String> = Vec::new();
    for addr in &clean_listed {
        if !candidates.contains(addr) {
            candidates.push(addr.clone());
        }
    }
    if !reached.is_empty() && !candidates.contains(&reached.to_owned()) {
        candidates.push(reached.to_owned());
    }
    if !listed_has_tailscale {
        if is_tailscale_address(&pairing.host) && !candidates.contains(&pairing.host) {
            candidates.push(pairing.host.clone());
        }
        for alt in &pairing.alternates {
            if is_tailscale_address(alt) && !candidates.contains(alt) {
                candidates.push(alt.clone());
            }
        }
    }

    let new_alternates: Vec<String> = candidates
        .into_iter()
        .filter(|addr| !addr.is_empty() && addr != &new_host)
        .collect();

    let changed = new_host != pairing.host
        || new_port != pairing.port
        || new_alternates != pairing.alternates;

    let mut updated = pairing.clone();
    updated.host = new_host;
    updated.port = new_port;
    updated.alternates = new_alternates;
    Some((updated, changed))
}

/// Renames a paired host locally (`A17-41`), keeping `paired_name` only while the local name
/// differs from the original name. Passing an empty or whitespace-only name reverts to the
/// original name.
///
/// Returns `(updated_pairing, changed)`.
#[must_use]
pub fn rename_client_host_pairing(
    saved: &ClientPairing,
    raw_name: Option<&str>,
) -> (ClientPairing, bool) {
    let cleaned = raw_name.map(clean_name).unwrap_or_default();
    let original = saved
        .paired_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&saved.host_name);

    let (new_host_name, new_paired_name) = if cleaned.is_empty() || cleaned == original {
        (original.to_owned(), None)
    } else {
        (cleaned, Some(original.to_owned()))
    };

    let changed = new_host_name != saved.host_name || new_paired_name != saved.paired_name;
    let mut updated = saved.clone();
    updated.host_name = new_host_name;
    updated.paired_name = new_paired_name;
    (updated, changed)
}

fn normalize_path_for_credential(raw: &str) -> String {
    let slash_normalized = raw.replace('/', "\\");
    let (prefix, rest) = if slash_normalized.len() >= 2
        && slash_normalized.as_bytes()[0].is_ascii_alphabetic()
        && slash_normalized.as_bytes()[1] == b':'
    {
        (
            slash_normalized[..2].to_ascii_lowercase(),
            &slash_normalized[2..],
        )
    } else {
        (String::new(), slash_normalized.as_str())
    };
    let rooted = rest.starts_with('\\');
    let mut stack: Vec<String> = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                if !stack.is_empty() {
                    stack.pop();
                }
            }
            seg => stack.push(seg.to_lowercase()),
        }
    }
    let mut out = prefix;
    if rooted {
        out.push('\\');
    }
    out.push_str(&stack.join("\\"));
    out
}

/// Computes the OS credential name for storing the paired remote engine token (`A17-39`).
///
/// When `data_root` and `local_app_dir` normalize to the same path (case-insensitively with
/// `.`/`..` and separator normalization), returns [`TOKEN_CREDENTIAL`]. Otherwise appends
/// `_{SHA256(normalized_data_root)[:12].upper()}` so multiple data roots do not collide.
#[must_use]
pub fn token_credential(data_root: &str, local_app_dir: &str) -> String {
    let norm_root = normalize_path_for_credential(data_root);
    let norm_local = normalize_path_for_credential(local_app_dir);
    if norm_root == norm_local {
        TOKEN_CREDENTIAL.to_owned()
    } else {
        let digest = Sha256::digest(norm_root.as_bytes());
        let suffix = &hex_encode_upper(&digest)[..12];
        format!("{TOKEN_CREDENTIAL}_{suffix}")
    }
}

/// Use the Python keyring slot for the current profile. Unix paths keep
/// their original case and slash separators, like os.path.normcase.
#[must_use]
pub fn profile_credential(paths: &ow_core::AppPaths) -> String {
    let real_path = |path: &std::path::Path| {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let text = path.to_string_lossy();
        #[cfg(windows)]
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        text.to_string()
    };
    let data = real_path(&paths.data_dir);
    let local = real_path(&paths.local_app_dir);
    if cfg!(windows) {
        return token_credential(&data, &local);
    }
    if data == local {
        return TOKEN_CREDENTIAL.to_owned();
    }
    let suffix = hex_encode_upper(&Sha256::digest(data.as_bytes()));
    format!("{TOKEN_CREDENTIAL}_{}", &suffix[..12])
}

/// Python falls back to the saved host when an older pairing has no display
/// name. The settings and status surfaces must agree with load_client_pairing.
#[must_use]
pub fn saved_host_name(client: &BTreeMap<String, Value>) -> Option<String> {
    ["host_name", "host"]
        .into_iter()
        .filter_map(|key| client.get(key)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Python stores host and port separately. Earlier desktop builds also
/// persisted an address-only display field, sometimes before pairing.
#[must_use]
pub fn saved_address(client: &BTreeMap<String, Value>) -> Option<String> {
    if let Some(host) = client
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let port = client
            .get("port")
            .and_then(|p| {
                p.as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .or_else(|| p.as_str()?.parse().ok())
            })
            .unwrap_or(DEFAULT_PORT);
        return Some(format_address(host, port));
    }
    client
        .get("address")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Thread-safe paired device registry on the host.
#[derive(Default)]
pub struct DeviceRegistry {
    devices: Mutex<Vec<PairedDevice>>,
    // Serialize changes through persistence. Readers can still authenticate
    // against the previous snapshot while the host saves a recovery grant.
    writer: Mutex<()>,
    on_change: Option<SaveDevices>,
}

/// Told the whole list after a computer is added, removed or renamed, so it can be saved.
pub type DevicesChanged = Box<dyn Fn(Vec<PairedDevice>) + Send + Sync>;
type SaveDevices = Box<dyn Fn(Vec<PairedDevice>) -> Result<(), RemoteError> + Send + Sync>;

impl DeviceRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry pre-populated with saved devices.
    #[must_use]
    pub fn with_devices(mut devices: Vec<PairedDevice>) -> Self {
        // Never let an alias in a saved profile grant access to another
        // current pairing, or let two pairings claim the same old owner.
        let mut claimed: std::collections::HashSet<_> =
            devices.iter().map(|d| d.id.clone()).collect();
        for device in &mut devices {
            device.record_owner_ids.retain(|id| {
                crate::records::require_owner(id).is_ok() && claimed.insert(id.clone())
            });
        }
        Self {
            devices: Mutex::new(devices),
            ..Self::default()
        }
    }

    /// Call `save` with every change to the list.
    #[must_use]
    pub fn saved_by(self, save: DevicesChanged) -> Self {
        self.try_saved_by(move |devices| {
            save(devices);
            Ok(())
        })
    }

    pub fn try_saved_by(
        mut self,
        save: impl Fn(Vec<PairedDevice>) -> Result<(), RemoteError> + Send + Sync + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(save));
        self
    }

    /// Saving may take a while and read the list again.
    fn changed(&self) {
        if let Some(save) = &self.on_change
            && let Err(err) = save(self.list())
        {
            tracing::warn!(%err, "Could not save the paired computers");
        }
    }

    /// Called only from the local host's recovery flow with transfers paused.
    pub(crate) fn attach_record_owner(
        &self,
        owner: &str,
        device_id: &str,
    ) -> Result<(), RemoteError> {
        crate::records::require_owner(owner)?;
        crate::records::require_owner(device_id)?;
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = self.list();
        if next
            .iter()
            .any(|d| d.id == owner || d.record_owner_ids.iter().any(|id| id == owner))
        {
            return Err(RemoteError::InvalidInput(
                "These records are no longer available for recovery.".into(),
            ));
        }
        let target = next.iter_mut().find(|d| d.id == device_id).ok_or_else(|| {
            RemoteError::InvalidInput(
                "Pair the receiving computer again before recovering its records.".into(),
            )
        })?;
        target.record_owner_ids.push(owner.to_owned());
        if let Some(save) = &self.on_change {
            save(next.clone())?;
        }
        *self
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
        Ok(())
    }

    /// Registers a newly paired device, generating a 32-byte URL-safe bearer token whose SHA-256
    /// digest is stored in the registry. Returns `(device, plaintext_token)`.
    pub fn add_device(&self, raw_name: &str, via: &str) -> (PairedDevice, String) {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut token_bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut token_bytes);
        let token = URL_SAFE_NO_PAD.encode(token_bytes);
        let digest = token_digest(&token);
        let id = Uuid::new_v4().simple().to_string();
        let now = Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string();
        let cleaned = clean_name(raw_name);
        let name = if cleaned.is_empty() {
            "Paired computer".to_owned()
        } else {
            cleaned
        };
        let device = PairedDevice {
            id,
            name: name.clone(),
            token_sha256: digest,
            paired_at: now.clone(),
            last_seen: now,
            via: via.to_owned(),
            paired_name: Some(name),
            record_owner_ids: Vec::new(),
        };
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(device.clone());
        self.changed();
        (device, token)
    }

    /// Authenticates `token` against every registered device in constant time (no early exit).
    #[must_use]
    pub fn authenticate(&self, token: &str) -> Option<PairedDevice> {
        if token.is_empty() {
            return None;
        }
        let candidate = token_digest(token);
        let guard = self
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut matched: Option<PairedDevice> = None;
        for device in guard.iter() {
            if constant_time_eq(device.token_sha256.as_bytes(), candidate.as_bytes()) {
                matched = Some(device.clone());
            }
        }
        matched
    }

    /// Removes a device by ID. Returns `true` if a device was removed.
    pub fn remove_device(&self, device_id: &str) -> bool {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut guard = self
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|d| d.id != device_id);
        let removed = guard.len() != before;
        drop(guard);
        if removed {
            self.changed();
        }
        removed
    }

    /// Renames a device by ID. Returns `true` if found.
    pub fn rename_device(&self, device_id: &str, new_name: &str) -> bool {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cleaned = clean_name(new_name);
        if cleaned.is_empty() {
            return false;
        }
        let mut guard = self
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(dev) = guard.iter_mut().find(|d| d.id == device_id) else {
            return false;
        };
        dev.name = cleaned;
        drop(guard);
        self.changed();
        true
    }

    /// Updates `last_seen` for `device_id`.
    pub fn touch_last_seen(&self, device_id: &str) {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string();
        let mut guard = self
            .devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(dev) = guard.iter_mut().find(|d| d.id == device_id) {
            dev.last_seen = now;
        }
    }

    /// Lists all paired devices.
    #[must_use]
    pub fn list(&self) -> Vec<PairedDevice> {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Looks up a paired device by ID.
    #[must_use]
    pub fn get(&self, device_id: &str) -> Option<PairedDevice> {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
    }
}

// ---------------------------------------------------------------------------
// 6-Digit Code Pairing
// ---------------------------------------------------------------------------

/// Strips non-digits from a user-entered pairing code (client side).
pub fn clean_pairing_code(raw: &str) -> Result<String, RemoteError> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return Err(RemoteError::InvalidInput(
            "Enter the pairing code shown on the host.".to_owned(),
        ));
    }
    Ok(digits)
}

/// Snapshot of an active code-pairing window on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodePairingStatus {
    pub code: String,
    pub expires_in: Duration,
    pub attempts_remaining: usize,
}

/// Outcome of verifying a client's pairing code against [`CodePairingManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeVerifyOutcome {
    Matched,
    Closed {
        code: &'static str,
        message: &'static str,
    },
    Wrong {
        code: &'static str,
        message: &'static str,
        closed_now: bool,
    },
}

struct ActiveCodePairing {
    code: String,
    expires_at: Instant,
    wrong_attempts: usize,
}

/// Manages the host's one-shot 6-digit code pairing window.
#[derive(Default)]
pub struct CodePairingManager {
    active: Mutex<Option<ActiveCodePairing>>,
}

impl CodePairingManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a pairing window for `ttl` with a random 6-digit code (or an explicit code in tests).
    pub fn open(&self, ttl: Duration) -> String {
        let mut bytes = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let value = u64::from_be_bytes(bytes) % 1_000_000;
        let code = format!("{value:06}");
        self.open_with_code(code.clone(), ttl);
        code
    }

    /// Opens pairing with a deterministic code (for tests / parity transcripts).
    pub fn open_with_code(&self, code: String, ttl: Duration) {
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(ActiveCodePairing {
            code,
            expires_at: Instant::now() + ttl,
            wrong_attempts: 0,
        });
    }

    /// Closes any active code pairing window.
    pub fn close(&self) {
        *self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Returns the active code pairing status if open and unexpired.
    #[must_use]
    pub fn status(&self) -> Option<CodePairingStatus> {
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let active = guard.as_ref()?;
        if now >= active.expires_at {
            *guard = None;
            return None;
        }
        Some(CodePairingStatus {
            code: active.code.clone(),
            expires_in: active.expires_at - now,
            attempts_remaining: MAX_CODE_WRONG_ATTEMPTS.saturating_sub(active.wrong_attempts),
        })
    }

    /// Verifies `submitted_code` (trimmed only, matching OpenWhisper's host semantics) in constant
    /// time. Consumes the code on success; closes pairing on the 5th wrong attempt.
    pub fn verify(&self, submitted_code: &str) -> CodeVerifyOutcome {
        let mut guard = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let Some(active) = guard.as_mut() else {
            return CodeVerifyOutcome::Closed {
                code: "pairing_closed",
                message: "Pairing isn't open on the host. Click \"Show a pairing code\" there and enter the code it shows.",
            };
        };
        if now >= active.expires_at {
            *guard = None;
            return CodeVerifyOutcome::Closed {
                code: "pairing_closed",
                message: "Pairing isn't open on the host. Click \"Show a pairing code\" there and enter the code it shows.",
            };
        }

        let trimmed = submitted_code.trim();
        if constant_time_eq(trimmed.as_bytes(), active.code.as_bytes()) {
            *guard = None;
            return CodeVerifyOutcome::Matched;
        }

        active.wrong_attempts += 1;
        if active.wrong_attempts >= MAX_CODE_WRONG_ATTEMPTS {
            *guard = None;
            CodeVerifyOutcome::Wrong {
                code: "bad_code",
                message: "Too many wrong codes. Start pairing again on the host.",
                closed_now: true,
            }
        } else {
            CodeVerifyOutcome::Wrong {
                code: "bad_code",
                message: "That code doesn't match the one on the host.",
                closed_now: false,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Approval Pairing with Deterministic 6-Digit SAS
// ---------------------------------------------------------------------------

/// Decision delivered to an awaiting approval pairing request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allowed,
    Denied,
    Stopped,
    Canceled,
    Timeout,
}

/// Public view of a pending approval request shown on the host UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalRequest {
    pub id: String,
    pub name: String,
    pub address: String,
    pub sas: String,
    pub formatted_sas: String,
    pub expires_at: Instant,
}

/// Rejection returned when admitting an incoming approval pairing request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRefusal {
    pub code: &'static str,
    pub message: String,
}

/// Ticket held by the host connection while running the commit -> nonce -> reveal -> wait flow.
pub struct AdmittedApproval {
    pub id: String,
    pub commit_hex: String,
    pub host_nonce: [u8; PAIRING_NONCE_BYTES],
    pub decision_rx: oneshot::Receiver<ApprovalDecision>,
}

struct ActiveApproval {
    id: String,
    name: String,
    address: String,
    host_nonce: [u8; PAIRING_NONCE_BYTES],
    sas: Option<String>,
    expires_at: Instant,
    decision_tx: Option<oneshot::Sender<ApprovalDecision>>,
}

/// Thread-safe state machine for host-side approval pairing with commit-reveal SAS verification.
pub struct ApprovalPairingManager {
    state: Mutex<ApprovalState>,
    sender_check: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    timeout: Duration,
}

struct ApprovalState {
    active: Option<ActiveApproval>,
    request_log: HashMap<String, VecDeque<Instant>>,
}

impl Default for ApprovalPairingManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalPairingManager {
    /// Creates an approval pairing manager with standard OpenWhisper sender check and 120 s TTL.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ApprovalState {
                active: None,
                request_log: HashMap::new(),
            }),
            sender_check: Arc::new(allowed_sender),
            timeout: APPROVAL_TIMEOUT,
        }
    }

    /// Creates a manager with a custom sender-admission predicate and timeout (for testing).
    #[must_use]
    pub fn with_policy(
        sender_check: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        timeout: Duration,
    ) -> Self {
        Self {
            state: Mutex::new(ApprovalState {
                active: None,
                request_log: HashMap::new(),
            }),
            sender_check,
            timeout,
        }
    }

    /// Configured approval timeout in seconds.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Admits a new `pair_request` from `sender_address`, enforcing network locality, per-address
    /// rate limits (4 / 600 s), and single-request concurrency.
    pub fn admit(
        &self,
        sender_address: &str,
        device_name: &str,
        host_name: &str,
    ) -> Result<AdmittedApproval, ApprovalRefusal> {
        if !(self.sender_check)(sender_address) {
            return Err(ApprovalRefusal {
                code: "approval_refused",
                message: "This host only takes pairing requests from its own network. Enter the pairing code shown there instead.".to_owned(),
            });
        }

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();

        {
            let log = guard
                .request_log
                .entry(sender_address.to_owned())
                .or_default();
            while log
                .front()
                .is_some_and(|t| now.duration_since(*t) > APPROVAL_RATE_WINDOW)
            {
                log.pop_front();
            }
            if log.len() >= MAX_APPROVAL_REQUESTS_PER_WINDOW {
                return Err(ApprovalRefusal {
                    code: "approval_limited",
                    message: "Too many pairing requests from this computer. Wait a few minutes, or enter the pairing code shown on the host.".to_owned(),
                });
            }
        }

        if let Some(existing) = guard.active.as_ref()
            && now < existing.expires_at
        {
            return Err(ApprovalRefusal {
                code: "approval_busy",
                message: format!(
                    "{host_name} is already asking about another computer. Try again in a minute."
                ),
            });
        }

        guard
            .request_log
            .entry(sender_address.to_owned())
            .or_default()
            .push_back(now);

        let mut host_nonce = [0u8; PAIRING_NONCE_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut host_nonce);
        let commit_hex = pairing_commitment(&host_nonce);
        let id = Uuid::new_v4().simple().to_string()[..12].to_owned();
        let (decision_tx, decision_rx) = oneshot::channel();

        let cleaned = clean_name(device_name);
        let display_name = if cleaned.is_empty() {
            sender_address.to_owned()
        } else {
            cleaned
        };

        guard.active = Some(ActiveApproval {
            id: id.clone(),
            name: display_name,
            address: sender_address.to_owned(),
            host_nonce,
            sas: None,
            expires_at: now + Duration::from_secs(10) + self.timeout,
            decision_tx: Some(decision_tx),
        });

        Ok(AdmittedApproval {
            id,
            commit_hex,
            host_nonce,
            decision_rx,
        })
    }

    /// Completes the commit-reveal step by incorporating the client's 32-byte nonce and computing
    /// the deterministic 6-digit SAS. Returns the computed 6-digit SAS if the request is still
    /// active.
    pub fn reveal_and_compute_sas(
        &self,
        request_id: &str,
        client_nonce: &[u8],
        host_fingerprint: &str,
    ) -> Option<String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = guard.active.as_mut()?;
        if active.id != request_id {
            return None;
        }
        let sas = pairing_sas(&active.host_nonce, client_nonce, host_fingerprint);
        active.sas = Some(sas.clone());
        active.expires_at = Instant::now() + self.timeout;
        Some(sas)
    }

    /// Returns the currently pending approval request once its SAS has been computed.
    #[must_use]
    pub fn pending_request(&self) -> Option<PendingApprovalRequest> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = guard.active.as_ref()?;
        let sas = active.sas.as_ref()?;
        if Instant::now() >= active.expires_at {
            return None;
        }
        Some(PendingApprovalRequest {
            id: active.id.clone(),
            name: active.name.clone(),
            address: active.address.clone(),
            sas: sas.clone(),
            formatted_sas: format_sas(sas),
            expires_at: active.expires_at,
        })
    }

    /// Owner answers a pending request (`allow = true` or `false`). Returns `true` if delivered.
    pub fn answer_request(&self, request_id: &str, allow: bool) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = guard.active.as_mut()
            && active.id == request_id
        {
            let decision = if allow {
                ApprovalDecision::Allowed
            } else {
                ApprovalDecision::Denied
            };
            if let Some(tx) = active.decision_tx.take() {
                let _ = tx.send(decision);
            }
            guard.active = None;
            return true;
        }
        false
    }

    /// Clears a finished, timed-out, or client-canceled request.
    pub fn clear_request(&self, request_id: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.active.as_ref().is_some_and(|a| a.id == request_id) {
            guard.active = None;
        }
    }

    /// Stops any pending approval request (when host sharing stops), notifying the waiting task.
    pub fn stop_all(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut active) = guard.active.take()
            && let Some(tx) = active.decision_tx.take()
        {
            let _ = tx.send(ApprovalDecision::Stopped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::certificate_fingerprint;

    #[test]
    fn unnamed_python_pairing_keeps_its_saved_host_visible() {
        for name in [
            Value::Null,
            Value::from(""),
            Value::from("   "),
            Value::from("Studio"),
        ] {
            let settings = serde_json::json!({"remote_engine_client":{
                "host":"devbox.local", "port":48000, "host_name":name,
                "fingerprint":"AB".repeat(32), "device_id":"laptop"
            }});
            let pairing = load_client_pairing(&settings).unwrap();
            let saved = serde_json::from_value(settings["remote_engine_client"].clone()).unwrap();
            assert_eq!(
                saved_host_name(&saved).as_deref(),
                Some(pairing.host_name.as_str())
            );
            assert_eq!(saved_address(&saved).as_deref(), Some("devbox.local:48000"));
            assert_eq!(
                pairing.host_name,
                if name == "Studio" {
                    "Studio"
                } else {
                    "devbox.local"
                }
            );
        }
    }

    #[test]
    fn device_registry_constant_time_auth_and_lifecycle() {
        let reg = DeviceRegistry::new();
        let (dev, token) = reg.add_device("Work Laptop", "code");
        assert_eq!(dev.name, "Work Laptop");
        assert_eq!(dev.via, "code");
        assert!(reg.authenticate(&token).is_some());
        assert!(reg.authenticate("wrong-token").is_none());
        assert!(reg.rename_device(&dev.id, "Renamed Laptop"));
        assert_eq!(reg.get(&dev.id).unwrap().name, "Renamed Laptop");
        assert!(reg.remove_device(&dev.id));
        assert!(reg.authenticate(&token).is_none());
    }

    #[test]
    fn code_pairing_attempts_and_expiry() {
        let mgr = CodePairingManager::new();
        assert!(matches!(
            mgr.verify("123456"),
            CodeVerifyOutcome::Closed { .. }
        ));

        mgr.open_with_code("246810".into(), Duration::from_secs(60));
        for i in 1..=4 {
            assert_eq!(
                mgr.verify("111111"),
                CodeVerifyOutcome::Wrong {
                    code: "bad_code",
                    message: "That code doesn't match the one on the host.",
                    closed_now: false,
                },
                "attempt {i}"
            );
            assert!(mgr.status().is_some());
        }
        // 5th wrong code closes pairing.
        assert_eq!(
            mgr.verify("111111"),
            CodeVerifyOutcome::Wrong {
                code: "bad_code",
                message: "Too many wrong codes. Start pairing again on the host.",
                closed_now: true,
            }
        );
        assert!(mgr.status().is_none());
        assert!(matches!(
            mgr.verify("246810"),
            CodeVerifyOutcome::Closed { .. }
        ));

        // Whitespace-padded valid code pairs and consumes the code.
        mgr.open_with_code("246810".into(), Duration::from_secs(60));
        assert_eq!(mgr.verify(" 246810 "), CodeVerifyOutcome::Matched);
        assert!(mgr.status().is_none());

        assert_eq!(clean_pairing_code(" 24-68 10 ").unwrap(), "246810");
        assert!(clean_pairing_code(" - ").is_err());
    }

    #[tokio::test]
    async fn approval_pairing_sas_rate_limit_and_busy() {
        let mgr = ApprovalPairingManager::new();
        let fp = certificate_fingerprint(b"host-cert");

        // External public IP is refused.
        let refused = mgr.admit("8.8.8.8", "Remote", "Studio");
        assert_eq!(refused.err().unwrap().code, "approval_refused");

        let admitted = mgr.admit("127.0.0.1", "Laptop", "Studio").expect("admit");
        // Second concurrent request is busy.
        let busy = mgr.admit("127.0.0.1", "Other", "Studio");
        assert_eq!(busy.err().unwrap().code, "approval_busy");

        let client_nonce = [0x42u8; PAIRING_NONCE_BYTES];
        let sas = mgr
            .reveal_and_compute_sas(&admitted.id, &client_nonce, &fp)
            .expect("sas");
        assert_eq!(sas, pairing_sas(&admitted.host_nonce, &client_nonce, &fp));
        let pending = mgr.pending_request().expect("pending");
        assert_eq!(pending.sas, sas);
        assert_eq!(pending.formatted_sas, format_sas(&sas));

        assert!(mgr.answer_request(&admitted.id, true));
        assert_eq!(
            admitted.decision_rx.await.unwrap(),
            ApprovalDecision::Allowed
        );
        assert!(mgr.pending_request().is_none());
    }
}
