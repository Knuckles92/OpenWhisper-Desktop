//! Product identity, path resolution, backup format recognition, and single-instance keys.
//!
//! All path computation is pure (no filesystem mutation or OS FFI) so callers and tests
//! can resolve paths deterministically for Windows, macOS, and Linux.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Static metadata describing the running OpenWhisper build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    #[serde(default)]
    pub client_only: bool,
    #[serde(default)]
    pub wayland: bool,
}

impl AppInfo {
    /// Metadata for the current build.
    #[must_use]
    pub fn current() -> Self {
        Self {
            name: AppIdentity::DISPLAY_NAME.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            platform: std::env::consts::OS.to_owned(),
            client_only: false,
            wayland: false,
        }
    }
}

/// Target operating system used for deterministic path and instance-key resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOs {
    Windows,
    MacOs,
    Linux,
}

impl TargetOs {
    /// Operating system the crate was compiled for.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// Product identity constants for OpenWhisper and legacy FioriVoce archive/data recognition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppIdentity {
    pub product: &'static str,
    pub data_dir_name: &'static str,
    pub env_prefix: &'static str,
    pub data_dir_env: &'static str,
    pub settings_file: &'static str,
    pub database_file: &'static str,
    pub log_file: &'static str,
    pub lease_file: &'static str,
    pub restore_dir: &'static str,
    pub credential_service: &'static str,
    pub backup_format: &'static str,
    pub backup_extension: &'static str,
    pub instance_key_prefix: &'static str,
    pub wake_name: &'static str,
    pub wake_name_spaced: &'static str,
}

impl AppIdentity {
    /// Name people see. The app was called OpenWhisper before 0.1.0-alpha.2, and the values in
    /// [`Self::openwhisper`] keep that name because existing data, credentials, backups, invites
    /// and installed copies are found by it.
    pub const DISPLAY_NAME: &'static str = "RustyWhisper";

    /// Primary OpenWhisper identity.
    #[must_use]
    pub const fn openwhisper() -> Self {
        Self {
            product: "OpenWhisper",
            data_dir_name: "OpenWhisper",
            env_prefix: "OPENWHISPER_",
            data_dir_env: "OPENWHISPER_DATA_DIR",
            settings_file: "openwhisper_settings.json",
            database_file: "openwhisper.db",
            log_file: "openwhisper.log",
            lease_file: ".openwhisper-data.lock",
            restore_dir: ".openwhisper-restore",
            credential_service: "OpenWhisper",
            backup_format: "openwhisper-backup",
            backup_extension: ".owbackup",
            instance_key_prefix: "openwhisper-ui",
            wake_name: "openwhisper",
            wake_name_spaced: "open whisper",
        }
    }

    /// Legacy FioriVoce identity recognized for `.fvbackup` inspection and restore.
    #[must_use]
    pub const fn fiorivoce_legacy() -> Self {
        Self {
            product: "FioriVoce",
            data_dir_name: "FioriVoce",
            env_prefix: "FIORIVOCE_",
            data_dir_env: "FIORIVOCE_DATA_DIR",
            settings_file: "fiorivoce_settings.json",
            database_file: "fiorivoce.db",
            log_file: "fiorivoce.log",
            lease_file: ".fiorivoce-data.lock",
            restore_dir: ".fiorivoce-restore",
            credential_service: "FioriVoce",
            backup_format: "fiorivoce-backup",
            backup_extension: ".fvbackup",
            instance_key_prefix: "fiorivoce-ui",
            wake_name: "fiorivoce",
            wake_name_spaced: "fiori voce",
        }
    }

    /// Build a product-prefixed environment variable name (e.g. `OPENWHISPER_LOG_LEVEL`).
    #[must_use]
    pub fn env_var(&self, suffix: &str) -> String {
        format!("{}{}", self.env_prefix, suffix)
    }

    /// Stored agent-picker built-in identifier shared across OpenWhisper settings files.
    pub const BUILTIN_AGENT_ID: &'static str = "openwhisper";
}

impl Default for AppIdentity {
    fn default() -> Self {
        Self::openwhisper()
    }
}

/// Recognized backup archive flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum BackupKind {
    /// Native OpenWhisper backup (`.owbackup`, format id `openwhisper-backup`).
    OpenWhisper,
    /// Legacy FioriVoce backup (`.fvbackup`, format id `fiorivoce-backup`).
    FioriVoceLegacy,
}

impl BackupKind {
    /// Recognize a backup kind from its file extension (case-insensitive).
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "owbackup" => Some(Self::OpenWhisper),
            "fvbackup" => Some(Self::FioriVoceLegacy),
            _ => None,
        }
    }

    /// Recognize a backup kind from its manifest `format` identifier.
    #[must_use]
    pub fn from_format_id(format_id: &str) -> Option<Self> {
        match format_id.trim() {
            "openwhisper-backup" => Some(Self::OpenWhisper),
            "fiorivoce-backup" => Some(Self::FioriVoceLegacy),
            _ => None,
        }
    }

    /// Associated [`AppIdentity`] for this backup archive kind.
    #[must_use]
    pub const fn identity(self) -> AppIdentity {
        match self {
            Self::OpenWhisper => AppIdentity::openwhisper(),
            Self::FioriVoceLegacy => AppIdentity::fiorivoce_legacy(),
        }
    }

    /// Expected manifest format identifier.
    #[must_use]
    pub const fn format_id(self) -> &'static str {
        self.identity().backup_format
    }

    /// Expected file extension including the leading dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        self.identity().backup_extension
    }

    /// Expected settings JSON path inside the ZIP archive.
    #[must_use]
    pub fn settings_member(self) -> String {
        format!("data/{}", self.identity().settings_file)
    }

    /// Expected SQLite database path inside the ZIP archive.
    #[must_use]
    pub fn database_member(self) -> String {
        format!("data/{}", self.identity().database_file)
    }
}

/// Pure environment variable lookup abstraction for deterministic testing.
pub trait EnvLookup {
    /// Read an environment variable by name.
    fn get_var(&self, key: &str) -> Option<String>;
}

/// Process environment reader backed by `std::env::var`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessEnv;

impl EnvLookup for ProcessEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

/// In-memory environment map for pure, isolated unit tests.
#[derive(Debug, Default, Clone)]
pub struct MapEnv {
    vars: BTreeMap<String, String>,
}

impl MapEnv {
    /// Create an empty map environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert an environment variable and return `self` for chaining.
    #[must_use]
    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    /// Set an environment variable in place.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }
}

impl EnvLookup for MapEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

/// Resolved OpenWhisper filesystem layout.
///
/// Mirrors `docs/port/differences.md` (`a01-no-checkout-data-root`):
/// - `OPENWHISPER_DATA_DIR` wins when set and non-empty (after `~` expansion).
/// - Otherwise the per-user application data directory is used; a source checkout never
///   becomes the data root.
/// - `components_dir` and `models_dir` stay under `local_app_dir` (not moved by
///   `OPENWHISPER_DATA_DIR`) so multi-gigabyte runtimes and models are not duplicated.
/// - `env_file()` is strictly `<data_dir>/.env` with no checkout fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPaths {
    pub local_app_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub log_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub meetings_dir: PathBuf,
    pub walkthroughs_dir: PathBuf,
    pub models_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    settings_filename: String,
    database_filename: String,
    log_filename: String,
    lease_filename: String,
    restore_dirname: String,
}

/// Where recordings, meetings and walkthroughs are saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFolders {
    pub recordings: PathBuf,
    pub meetings: PathBuf,
    pub captures: PathBuf,
}

impl SaveFolders {
    /// Folders that are not in their default place, each with the group backups file it under.
    #[must_use]
    pub fn moved_from(&self, paths: &AppPaths) -> Vec<(String, PathBuf)> {
        [
            ("recordings", &self.recordings, &paths.recordings_dir),
            ("meetings", &self.meetings, &paths.meetings_dir),
            ("captures", &self.captures, &paths.data_dir.join("captures")),
        ]
        .into_iter()
        .filter(|(_, current, default)| current != default)
        .map(|(group, current, _)| (group.to_owned(), current.clone()))
        .collect()
    }

    /// Each folder's own setting wins, then the main save folder, then the data folder. A stored
    /// path that is not absolute is ignored.
    #[must_use]
    pub fn resolve(paths: &AppPaths, general: &crate::settings::GeneralSettings) -> Self {
        let set = |raw: &str| Some(PathBuf::from(raw.trim())).filter(|p| p.is_absolute());
        let main = set(&general.save_directory);
        let pick = |own: &str, name: &str, default: &PathBuf| {
            set(own)
                .or_else(|| main.as_ref().map(|m| m.join(name)))
                .unwrap_or_else(|| default.clone())
        };
        Self {
            recordings: pick(
                &general.recordings_directory,
                "recordings",
                &paths.recordings_dir,
            ),
            meetings: pick(&general.meetings_directory, "meetings", &paths.meetings_dir),
            captures: pick(
                &general.captures_directory,
                "captures",
                &paths.walkthroughs_dir,
            ),
        }
    }
}

impl AppPaths {
    /// Resolve OpenWhisper paths for the current OS using the real process environment.
    #[must_use]
    pub fn resolve_current() -> Self {
        // Keep the archive format and explicit data-root override, but never
        // implicitly adopt a Python installation's settings, components or DB.
        let identity = AppIdentity {
            data_dir_name: "OpenWhisper-Rust",
            ..AppIdentity::openwhisper()
        };
        Self::resolve(identity, &ProcessEnv, TargetOs::current())
    }

    /// Resolve paths deterministically from an identity, environment lookup, and target OS.
    #[must_use]
    pub fn resolve<E: EnvLookup>(identity: AppIdentity, env: &E, os: TargetOs) -> Self {
        let local_app_dir = per_user_app_dir(identity, env, os);
        let data_dir = env
            .get_var(identity.data_dir_env)
            .filter(|v| !v.trim().is_empty())
            .map(|raw| expand_user(raw.trim(), env, os))
            .unwrap_or_else(|| local_app_dir.clone());

        Self {
            config_dir: data_dir.clone(),
            cache_dir: local_app_dir.join("cache"),
            log_dir: data_dir.join("logs"),
            backups_dir: data_dir.join("backups"),
            recordings_dir: data_dir.join("recordings"),
            meetings_dir: data_dir.join("meetings"),
            walkthroughs_dir: data_dir.join("captures"),
            models_dir: local_app_dir.join("speech-models"),
            runtimes_dir: local_app_dir.join("components"),
            local_app_dir,
            data_dir,
            settings_filename: identity.settings_file.to_owned(),
            database_filename: identity.database_file.to_owned(),
            log_filename: identity.log_file.to_owned(),
            lease_filename: identity.lease_file.to_owned(),
            restore_dirname: identity.restore_dir.to_owned(),
        }
    }

    /// The layout of an OpenWhisper data folder other than this process's own.
    #[must_use]
    pub fn for_data_dir(data_dir: &Path, identity: AppIdentity) -> Self {
        let env = MapEnv::new().with_var(identity.data_dir_env, data_dir.to_string_lossy());
        Self::resolve(identity, &env, TargetOs::current())
    }

    /// Path to `openwhisper_settings.json`.
    #[must_use]
    pub fn settings_file(&self) -> PathBuf {
        self.data_dir.join(&self.settings_filename)
    }

    /// Path to `openwhisper.db`.
    #[must_use]
    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join(&self.database_filename)
    }

    /// Path to `openwhisper.log`.
    #[must_use]
    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join(&self.log_filename)
    }

    /// Path to `<data_dir>/.env` (never falls back to a source checkout).
    #[must_use]
    pub fn env_file(&self) -> PathBuf {
        self.data_dir.join(".env")
    }

    /// Path to the cross-process data lease lock file.
    #[must_use]
    pub fn lease_file(&self) -> PathBuf {
        self.data_dir.join(&self.lease_filename)
    }

    /// Path to the staged backup restore directory.
    #[must_use]
    pub fn restore_dir(&self) -> PathBuf {
        self.data_dir.join(&self.restore_dirname)
    }

    /// Path to the floating Scratchpad autosave file.
    #[must_use]
    pub fn scratchpad_file(&self) -> PathBuf {
        self.data_dir.join("scratchpad.txt")
    }

    /// Path to the active dictation recording WAV file.
    #[must_use]
    pub fn recorded_audio_file(&self) -> PathBuf {
        self.data_dir.join("recorded_audio.wav")
    }

    /// Resolve a named file directly inside `data_dir`.
    #[must_use]
    pub fn user_file(&self, name: &str) -> PathBuf {
        self.data_dir.join(name)
    }
}

/// Expand a leading `~` using Python-compatible rules for `os`.
#[must_use]
pub fn expand_user<E: EnvLookup>(raw: &str, env: &E, os: TargetOs) -> PathBuf {
    if raw != "~" && !raw.starts_with("~/") && !(os == TargetOs::Windows && raw.starts_with("~\\"))
    {
        return PathBuf::from(raw);
    }

    let home = match os {
        TargetOs::Windows => env
            .get_var("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| {
                let drive = env.get_var("HOMEDRIVE").unwrap_or_default();
                let path = env.get_var("HOMEPATH")?;
                if path.is_empty() {
                    None
                } else {
                    Some(format!("{drive}{path}"))
                }
            }),
        TargetOs::MacOs | TargetOs::Linux => env
            .get_var("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| h.trim_end_matches('/').to_owned()),
    };

    let Some(home_dir) = home else {
        return PathBuf::from(raw);
    };

    if raw == "~" {
        return PathBuf::from(home_dir);
    }

    let rest = &raw[2..];
    let mut out = PathBuf::from(home_dir);
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

fn per_user_app_dir<E: EnvLookup>(identity: AppIdentity, env: &E, os: TargetOs) -> PathBuf {
    let base = match os {
        TargetOs::Windows => env
            .get_var("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| expand_user("~", env, os)),
        TargetOs::MacOs => expand_user("~/Library/Application Support", env, os),
        TargetOs::Linux => env
            .get_var("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| expand_user("~/.local/share", env, os)),
    };
    base.join(identity.data_dir_name)
}

/// Normalize a data-root path string for single-instance hashing.
///
/// On Windows, slashes are normalized to `\` and the path is lowercased so differing
/// case or separator styles map to the same single-instance lock.
#[must_use]
pub fn normalize_data_root_for_key(data_root: &Path, os: TargetOs) -> String {
    let raw = data_root.to_string_lossy();
    match os {
        TargetOs::Windows => {
            let replaced = raw.replace('/', "\\");
            let trimmed = replaced.trim_end_matches('\\');
            if trimmed.is_empty() {
                replaced.to_ascii_lowercase()
            } else {
                trimmed.to_ascii_lowercase()
            }
        }
        TargetOs::MacOs | TargetOs::Linux => {
            let trimmed = raw.trim_end_matches('/');
            if trimmed.is_empty() {
                raw.into_owned()
            } else {
                trimmed.to_owned()
            }
        }
    }
}

/// Generate the 16-hex-character single-instance key for a data directory.
#[must_use]
pub fn single_instance_key(data_root: &Path, os: TargetOs) -> String {
    let normalized = normalize_data_root_for_key(data_root, os);
    let digest = sha256_hex(normalized.as_bytes());
    digest[..16].to_owned()
}

/// Generate the platform-scoped single-instance lock/pipe name.
///
/// Matches `docs/port/differences.md` (`a01-single-instance-every-platform`):
/// `<prefix>-<account_part>-<16_hex_key>`, where `<account_part>` is the UID string on
/// POSIX and the first 8 hex digits of the SHA-256 of the lower-case account name on Windows.
#[must_use]
pub fn single_instance_name(
    identity: AppIdentity,
    account: &str,
    data_root: &Path,
    os: TargetOs,
) -> String {
    let user_part = match os {
        TargetOs::Windows => {
            let lower = account.trim().to_ascii_lowercase();
            sha256_hex(lower.as_bytes())[..8].to_owned()
        }
        TargetOs::MacOs | TargetOs::Linux => account.trim().to_owned(),
    };
    let key = single_instance_key(data_root, os);
    format!("{}-{}-{}", identity.instance_key_prefix, user_part, key)
}

/// Pure-Rust FIPS 180-4 SHA-256 returning a 64-character lowercase hex digest.
///
/// Kept self-contained inside `ow-core` so the crate maintains zero crypto/OS dependencies.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn app_paths_env_override_wins_for_data_but_keeps_runtimes_per_user() {
        let env = MapEnv::new()
            .with_var("LOCALAPPDATA", r"C:\Users\Alice\AppData\Local")
            .with_var("OPENWHISPER_DATA_DIR", r"D:\CustomData");

        let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::Windows);
        assert_eq!(paths.data_dir, PathBuf::from(r"D:\CustomData"));
        assert_eq!(
            paths.settings_file(),
            PathBuf::from(r"D:\CustomData").join("openwhisper_settings.json")
        );
        assert_eq!(
            paths.database_file(),
            PathBuf::from(r"D:\CustomData").join("openwhisper.db")
        );
        assert_eq!(
            paths.env_file(),
            PathBuf::from(r"D:\CustomData").join(".env")
        );
        assert_eq!(
            paths.runtimes_dir,
            PathBuf::from(r"C:\Users\Alice\AppData\Local")
                .join("OpenWhisper")
                .join("components")
        );
        assert_eq!(
            paths.models_dir,
            PathBuf::from(r"C:\Users\Alice\AppData\Local")
                .join("OpenWhisper")
                .join("speech-models")
        );
    }

    #[test]
    fn app_paths_linux_and_macos_defaults() {
        let linux_env = MapEnv::new().with_var("HOME", "/home/alice");
        let linux_paths =
            AppPaths::resolve(AppIdentity::openwhisper(), &linux_env, TargetOs::Linux);
        assert_eq!(
            linux_paths.data_dir,
            PathBuf::from("/home/alice/.local/share/OpenWhisper")
        );

        let xdg_env = MapEnv::new()
            .with_var("HOME", "/home/alice")
            .with_var("XDG_DATA_HOME", "/var/xdg");
        let xdg_paths = AppPaths::resolve(AppIdentity::openwhisper(), &xdg_env, TargetOs::Linux);
        assert_eq!(xdg_paths.data_dir, PathBuf::from("/var/xdg/OpenWhisper"));

        let mac_env = MapEnv::new().with_var("HOME", "/Users/alice");
        let mac_paths = AppPaths::resolve(AppIdentity::openwhisper(), &mac_env, TargetOs::MacOs);
        assert_eq!(
            mac_paths.data_dir,
            PathBuf::from("/Users/alice/Library/Application Support/OpenWhisper")
        );
    }

    #[test]
    fn recognizes_owbackup_and_legacy_fvbackup() {
        assert_eq!(
            BackupKind::from_path(Path::new("OpenWhisper-auto-2026.owbackup")),
            Some(BackupKind::OpenWhisper)
        );
        assert_eq!(
            BackupKind::from_path(Path::new("archive.FVBACKUP")),
            Some(BackupKind::FioriVoceLegacy)
        );
        assert_eq!(BackupKind::from_path(Path::new("backup.zip")), None);

        assert_eq!(
            BackupKind::from_format_id("openwhisper-backup"),
            Some(BackupKind::OpenWhisper)
        );
        assert_eq!(
            BackupKind::from_format_id("fiorivoce-backup"),
            Some(BackupKind::FioriVoceLegacy)
        );
        assert_eq!(
            BackupKind::OpenWhisper.settings_member(),
            "data/openwhisper_settings.json"
        );
        assert_eq!(
            BackupKind::FioriVoceLegacy.settings_member(),
            "data/fiorivoce_settings.json"
        );
    }

    #[test]
    fn single_instance_name_separates_accounts_and_normalizes_windows_paths() {
        let id = AppIdentity::openwhisper();
        let a = single_instance_name(id, "Alice", Path::new(r"C:\Data\OW\"), TargetOs::Windows);
        let b = single_instance_name(id, "alice", Path::new("c:/data/ow"), TargetOs::Windows);
        let c = single_instance_name(id, "bob", Path::new(r"C:\Data\OW"), TargetOs::Windows);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("openwhisper-ui-"));

        let posix = single_instance_name(id, "1000", Path::new("/home/alice/ow/"), TargetOs::Linux);
        assert!(posix.starts_with("openwhisper-ui-1000-"));
    }

    #[test]
    fn expand_user_handles_windows_and_posix_rules() {
        let win_env = MapEnv::new()
            .with_var("HOMEDRIVE", "C:")
            .with_var("HOMEPATH", r"\Users\Bob");
        assert_eq!(
            expand_user(r"~\data", &win_env, TargetOs::Windows),
            PathBuf::from(r"C:\Users\Bob").join("data")
        );

        let empty_env = MapEnv::new();
        assert_eq!(
            expand_user("~/data", &empty_env, TargetOs::Linux),
            PathBuf::from("~/data")
        );
    }
}
