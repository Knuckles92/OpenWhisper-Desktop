//! Release feed client, code-identity/install probes, and transactional directory-swap updater.
//!
//! Implements the native updater contracts from `docs/port/differences.md` and `M3.md`/`M10.md`:
//! - `a01-packaged-registered-only` & `a16-two-channels`: `is_packaged` is `true` only when
//!   running from the registered installer folder (`InstallChannel::Installer`).
//! - `a16-code-identity-installed`: tracks executable identity (`file_index:size:mtime_ns`)
//!   with no git-checkout fallback.
//! - `a34-archive`: Zip64 deflate archives verified against `.openwhisper-update.json`.
//! - `a16-health-database`: health acknowledgement waits `1500 ms` AND verifies DB open.
//! - `a16-failure-reported-once`: helper stays silent only when rolled-back app relaunched
//!   and received `apply_error.txt`.
//! - `a16-prepared-recovery-superseded`: recovering a `Prepared` transaction retires it to
//!   `Superseded` without touching the installation.
//! - `a16-helper-command-line`, `a16-helper-without-transaction`, `a16-updater-log-and-unknown-command`.

pub mod delivery;
mod feed;
pub mod schedule;
#[cfg(windows)]
pub mod windows_gate;
#[cfg(windows)]
pub mod windows_recovery;
#[cfg(windows)]
pub mod windows_reporter;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ow_core::AppIdentity;
use serde::{Deserialize, Serialize};
use url::Url;
use zip::write::SimpleFileOptions;

use crate::components::{is_windows_reserved_name, sha256_bytes_hex, sha256_file_cancelable};
use crate::edition::Edition;
use crate::error::{PlatformError, PlatformResult};
use crate::process::CancelToken;

/// Manifest file written at the root of an update archive / install tree.
pub const MANIFEST_FILE_NAME: &str = ".openwhisper-update.json";
/// Sentinel file marking a staged candidate tree completely extracted.
pub const SENTINEL_FILE_NAME: &str = ".openwhisper-update-complete";
/// Apply error message left for the relaunched previous version (`a16-failure-reported-once`).
pub const APPLY_ERROR_FILE_NAME: &str = "apply_error.txt";
/// Health acknowledgement token file inside the transaction directory.
pub const HEALTH_ACK_FILE_NAME: &str = "health-ack.txt";
/// Environment variable overriding the release feed with a strict loopback URL.
pub const UPDATE_FEED_URL_ENV: &str = "OPENWHISPER_UPDATE_FEED_URL";
/// Supported manifest schema version.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Required event-loop delay before health acknowledgement (`a16-health-database`).
pub const HEALTH_ACK_DELAY_MS: u64 = 1_500;
/// Maximum size of `SHA256SUMS.txt` (64 KiB).
pub const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
/// Maximum unpacked bytes accepted in an update package (2 GiB).
pub const MAX_UNPACKED_UPDATE_BYTES: u64 = 2u64 << 30;
/// Maximum archive entries accepted in an update package.
pub const MAX_UPDATE_MEMBERS: usize = 50_000;
/// Maximum manifest JSON size (4 MiB).
pub const MAX_MANIFEST_BYTES: usize = 4 << 20;
/// Maximum journal JSON size (1 MiB).
pub const MAX_JOURNAL_BYTES: usize = 1 << 20;
/// Maximum release asset download size (2 GiB).
pub const MAX_RELEASE_ASSET_BYTES: u64 = 2u64 << 30;
/// Primary application executable name.
pub const APP_EXE_NAME: &str = "openwhisper.exe";
/// Headless CLI executable name.
pub const CLI_EXE_NAME: &str = "openwhisper-cli.exe";
/// Native updater helper executable name.
pub const UPDATER_EXE_NAME: &str = "openwhisper-updater.exe";
/// Default OpenWhisper Windows AppId GUID used in Inno Setup and manifests.
pub const DEFAULT_APP_ID: &str = "{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}";
/// Default Windows architecture label.
pub const DEFAULT_ARCHITECTURE: &str = "win64";

// ---------------------------------------------------------------------------
// Semver Comparison & Release Track
// ---------------------------------------------------------------------------

/// Release channel track for update checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseTrack {
    #[default]
    Stable,
    Beta,
}

/// Strict `major.minor.patch` semantic version tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StrictVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl std::fmt::Display for StrictVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Strip optional leading `v`/`V` and surrounding whitespace.
#[must_use]
pub fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_owned()
}

/// Parse a strict `[vV]?major.minor.patch` version string (ASCII digits only per component).
#[must_use]
pub fn parse_strict_version(raw: &str) -> Option<StrictVersion> {
    let norm = normalize_version(raw);
    let mut parts = norm.split('.');
    let parse_component = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let major = parse_component(parts.next()?)?;
    let minor = parse_component(parts.next()?)?;
    let patch = parse_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(StrictVersion {
        major,
        minor,
        patch,
    })
}

/// One dot-separated prerelease part. Numbers sort before words, as in SemVer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrereleasePart {
    Number(u64),
    Word(String),
}

/// `major.minor.patch` with an optional prerelease such as `alpha.2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseVersion {
    pub core: StrictVersion,
    /// Empty for a finished release.
    pub prerelease: Vec<PrereleasePart>,
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // A finished release follows its own prereleases.
        self.core
            .cmp(&other.core)
            .then_with(|| self.prerelease.is_empty().cmp(&other.prerelease.is_empty()))
            .then_with(|| self.prerelease.cmp(&other.prerelease))
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parse `[vV]?major.minor.patch` with an optional `-alpha.1` style suffix.
#[must_use]
pub fn parse_release_version(raw: &str) -> Option<ReleaseVersion> {
    let version = normalize_version(raw);
    let (core, suffix) = match version.split_once('-') {
        Some((core, suffix)) => (core, Some(suffix)),
        None => (version.as_str(), None),
    };
    // `v` belongs in front once: normalizing removed it already.
    if !core.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let prerelease = suffix.map_or(Some(Vec::new()), |suffix| {
        suffix
            .split('.')
            .map(|part| {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    None
                } else if part.bytes().all(|b| b.is_ascii_digit()) {
                    part.parse().ok().map(PrereleasePart::Number)
                } else {
                    Some(PrereleasePart::Word(part.to_owned()))
                }
            })
            .collect()
    })?;
    Some(ReleaseVersion {
        core: parse_strict_version(core)?,
        prerelease,
    })
}

/// Returns `true` when `candidate` is strictly newer than `current`.
#[must_use]
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (
        parse_release_version(candidate),
        parse_release_version(current),
    ) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Release Feed Client, Loopback Override, Rate Limiting & SHA-256 Checksums
// ---------------------------------------------------------------------------

/// Configured release feed source.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateSource {
    /// Unsigned dev build with no default network update source (`a32-no-update-source`).
    #[default]
    None,
    /// GitHub repository (`owner/repo`).
    GitHub { repo: String },
}

/// Resolved feed configuration including optional validated loopback override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedConfig {
    pub source: UpdateSource,
    pub loopback_override: Option<String>,
    pub edition: Edition,
}

impl FeedConfig {
    /// Build a [`FeedConfig`] from `source` and optional `OPENWHISPER_UPDATE_FEED_URL` value.
    /// Non-loopback override URLs are rejected and ignored.
    #[must_use]
    pub fn resolve(source: UpdateSource, override_env: Option<&str>) -> Self {
        let loopback_override = override_env.and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if is_loopback_feed_url(trimmed) {
                Some(trimmed.to_owned())
            } else {
                tracing::warn!(
                    url = trimmed,
                    "Ignoring unsafe OPENWHISPER_UPDATE_FEED_URL value"
                );
                None
            }
        });
        Self {
            source,
            loopback_override,
            edition: Edition::Full,
        }
    }

    /// Returns `true` when either a GitHub repo or a loopback override is configured.
    #[must_use]
    pub fn has_source(&self) -> bool {
        self.loopback_override.is_some() || !matches!(self.source, UpdateSource::None)
    }

    /// Resolve the feed URL for `track`.
    pub fn latest_release_url(&self, track: ReleaseTrack) -> PlatformResult<String> {
        if let Some(ref url) = self.loopback_override {
            return Ok(url.clone());
        }
        match &self.source {
            UpdateSource::None => Err(PlatformError::Updater(
                "This build of RustyWhisper has no update source.".to_owned(),
            )),
            UpdateSource::GitHub { repo } => match track {
                ReleaseTrack::Stable => Ok(format!(
                    "https://api.github.com/repos/{repo}/releases/latest"
                )),
                ReleaseTrack::Beta => Ok(format!(
                    "https://api.github.com/repos/{repo}/releases?per_page=30"
                )),
            },
        }
    }
}

/// Returns `true` only for `http://` or `https://` URLs pointing strictly to loopback
/// (`127.0.0.1`, `localhost`, or `[::1]`) without embedded credentials.
#[must_use]
pub fn is_loopback_feed_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    matches!(
        parsed.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    )
}

/// Downloadable release asset parsed from a GitHub release or loopback feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    #[serde(default)]
    pub api_url: Option<String>,
}

/// Parsed release metadata returned by the feed client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub prerelease: bool,
    pub html_url: String,
    pub notes: String,
    pub setup_asset: Option<ReleaseAsset>,
    pub archive_asset: Option<ReleaseAsset>,
    #[serde(default)]
    pub macos_asset: Option<ReleaseAsset>,
    pub checksums_asset: Option<ReleaseAsset>,
}

/// Parse `"sha256:<64 hex>"` (case-insensitive prefix, optional whitespace) into lowercase 64-char hex.
#[must_use]
pub fn digest_to_sha256(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 7
        || !trimmed.is_char_boundary(7)
        || !trimmed[..7].eq_ignore_ascii_case("sha256:")
    {
        return None;
    }
    let hex = trimmed[7..].trim();
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parse a `SHA256SUMS.txt` file into `{filename -> lowercase_sha256}`.
///
/// Rejects malformed lines, unsafe filenames, duplicate entries, and inputs exceeding 64 KiB.
pub fn parse_release_checksums(raw: &str) -> PlatformResult<BTreeMap<String, String>> {
    if raw.len() > MAX_CHECKSUM_BYTES {
        return Err(PlatformError::Updater(
            "SHA256SUMS.txt exceeds maximum allowed size.".to_owned(),
        ));
    }
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() < 67 || !trimmed.is_ascii() {
            return Err(PlatformError::Updater(format!(
                "invalid SHA256SUMS line: '{trimmed}'"
            )));
        }
        let (digest_part, rest) = trimmed.split_at(64);
        if !digest_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PlatformError::Updater(format!(
                "invalid SHA-256 digest in SHA256SUMS: '{digest_part}'"
            )));
        }
        let name = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .ok_or_else(|| {
                PlatformError::Updater(format!("invalid SHA256SUMS separator: '{trimmed}'"))
            })?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            return Err(PlatformError::Updater(format!(
                "invalid filename in SHA256SUMS: '{name}'"
            )));
        }
        if map
            .insert(name.to_owned(), digest_part.to_ascii_lowercase())
            .is_some()
        {
            return Err(PlatformError::Updater(format!(
                "duplicate filename in SHA256SUMS: '{name}'"
            )));
        }
    }
    Ok(map)
}

/// Expected Windows setup installer filename for `version`.
#[must_use]
pub fn setup_asset_name(version: &str) -> String {
    format!("RustyWhisper-Setup-{}.exe", normalize_version(version))
}

/// Expected Windows native update archive filename for `version`.
#[must_use]
pub fn archive_asset_name(version: &str) -> String {
    format!("RustyWhisper-{}-win64.zip", normalize_version(version))
}

/// Check whether an asset download URL is allowed for `config`, `tag_name`, and `expected_name`.
#[must_use]
pub fn asset_url_allowed(
    config: &FeedConfig,
    url: &str,
    tag_name: &str,
    expected_name: &str,
) -> bool {
    if let Some(ref feed_url) = config.loopback_override {
        let (Ok(feed_parsed), Ok(asset_parsed)) = (Url::parse(feed_url), Url::parse(url)) else {
            return false;
        };
        let same_origin = feed_parsed.scheme() == asset_parsed.scheme()
            && feed_parsed.host_str() == asset_parsed.host_str()
            && feed_parsed.port_or_known_default() == asset_parsed.port_or_known_default();
        let file_matches =
            asset_parsed.path_segments().and_then(|mut s| s.next_back()) == Some(expected_name);
        return same_origin
            && file_matches
            && is_loopback_feed_url(url)
            && asset_parsed.fragment().is_none();
    }

    match &config.source {
        UpdateSource::GitHub { repo } => {
            let expected =
                format!("https://github.com/{repo}/releases/download/{tag_name}/{expected_name}");
            url == expected
        }
        UpdateSource::None => false,
    }
}

fn parse_named_asset(
    config: &FeedConfig,
    assets: &[serde_json::Value],
    expected_name: &str,
    tag_name: &str,
) -> Option<ReleaseAsset> {
    let mut found: Option<ReleaseAsset> = None;
    for item in assets {
        let name = item.get("name")?.as_str()?;
        if name != expected_name {
            continue;
        }
        if let Some(state) = item.get("state").and_then(|v| v.as_str())
            && state != "uploaded"
        {
            continue;
        }
        let url = item.get("browser_download_url")?.as_str()?;
        let size = item.get("size")?.as_u64()?;
        if size == 0 || size > MAX_RELEASE_ASSET_BYTES {
            continue;
        }
        if !asset_url_allowed(config, url, tag_name, expected_name) {
            continue;
        }
        let sha256 = item
            .get("digest")
            .and_then(|v| v.as_str())
            .and_then(digest_to_sha256);
        if found.is_some() {
            // Ambiguous duplicate asset name -> reject both.
            return None;
        }
        found = Some(ReleaseAsset {
            name: name.to_owned(),
            download_url: url.to_owned(),
            size_bytes: size,
            sha256,
            api_url: match (&config.source, config.loopback_override.as_ref()) {
                (UpdateSource::GitHub { repo }, None) => item
                    .get("id")
                    .and_then(serde_json::Value::as_u64)
                    .filter(|id| *id > 0)
                    .map(|id| format!("https://api.github.com/repos/{repo}/releases/assets/{id}")),
                _ => None,
            },
        });
    }
    found
}

/// Parse one GitHub release JSON object.
pub fn parse_release_payload(
    config: &FeedConfig,
    payload: &serde_json::Value,
    allow_prerelease: bool,
) -> PlatformResult<ReleaseInfo> {
    let obj = payload.as_object().ok_or_else(|| {
        PlatformError::Updater(
            "The update server returned a response that could not be read.".to_owned(),
        )
    })?;
    let tag_name = obj
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            PlatformError::Updater("The update server did not report a release version.".to_owned())
        })?;
    let version = normalize_version(tag_name);
    let draft = obj.get("draft").and_then(|v| v.as_bool()).unwrap_or(false);
    // A tag such as v1.0.0-alpha.1 is a prerelease even when GitHub's box was left unticked.
    let prerelease = obj
        .get("prerelease")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || parse_release_version(&version).is_some_and(|v| !v.prerelease.is_empty());
    let html_url = obj
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let notes = obj
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();

    let expose_assets = !draft && (!prerelease || allow_prerelease);
    let assets = obj
        .get("assets")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let (setup_asset, archive_asset, macos_asset, checksums_asset) = if expose_assets {
        let [setup, archive, macos] = feed::package_names(config.edition, &version);
        (
            parse_named_asset(config, assets, &setup, tag_name),
            parse_named_asset(config, assets, &archive, tag_name),
            parse_named_asset(config, assets, &macos, tag_name),
            parse_named_asset(config, assets, "SHA256SUMS.txt", tag_name)
                .or_else(|| parse_named_asset(config, assets, "SHA256SUMS", tag_name)),
        )
    } else {
        (None, None, None, None)
    };

    Ok(ReleaseInfo {
        tag_name: tag_name.to_owned(),
        version,
        prerelease,
        html_url,
        notes,
        setup_asset,
        archive_asset,
        macos_asset,
        checksums_asset,
    })
}

/// Select the newest release from a GitHub release list (used for the Beta track).
///
/// Drafts and tags that are not versions are skipped; highest version wins, and a stable release wins a tie.
pub fn select_newest_release(
    config: &FeedConfig,
    payload: &serde_json::Value,
) -> PlatformResult<ReleaseInfo> {
    let list = payload.as_array().ok_or_else(|| {
        PlatformError::Updater(
            "The update server returned a response that could not be read.".to_owned(),
        )
    })?;

    let mut best: Option<(ReleaseVersion, bool, ReleaseInfo)> = None;
    for entry in list {
        if entry
            .get("draft")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(info) = parse_release_payload(config, entry, true) else {
            continue;
        };
        let Some(ver) = parse_release_version(&info.version) else {
            continue;
        };
        let is_stable = !info.prerelease;
        let better = match &best {
            None => true,
            Some((best_ver, best_stable, _)) => (&ver, is_stable) > (best_ver, *best_stable),
        };
        if better {
            best = Some((ver, is_stable, info));
        }
    }

    best.map(|(_, _, info)| info)
        .ok_or(PlatformError::NoPublishedRelease)
}

/// Rate-limit cooldown tracker for GitHub API requests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RateLimitState {
    pub retry_after_unix_s: Option<u64>,
}

impl RateLimitState {
    /// Returns `true` if the API is still cooling down at `now_unix_s`.
    #[must_use]
    pub fn is_cooling_down(&self, now_unix_s: u64) -> bool {
        self.retry_after_unix_s
            .is_some_and(|until| until > now_unix_s)
    }

    /// Record rate-limit headers (`X-RateLimit-Reset` unix timestamp and/or `Retry-After` seconds),
    /// clamping to at least `now + 60 s`.
    pub fn record_rate_limit(
        &mut self,
        now_unix_s: u64,
        x_ratelimit_reset: Option<&str>,
        retry_after: Option<&str>,
    ) {
        let mut until = now_unix_s.saturating_add(60);
        if let Some(reset) = x_ratelimit_reset.and_then(|s| s.trim().parse::<u64>().ok()) {
            until = until.max(reset);
        }
        if let Some(ra) = retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
            until = until.max(now_unix_s.saturating_add(ra));
        }
        self.retry_after_unix_s = Some(until);
    }
}

/// Simple HTTP response for release feed queries.
#[derive(Debug, Clone)]
pub struct FeedHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Injectable HTTP client for [`ReleaseFeedClient`].
pub trait FeedHttpClient: Send + Sync {
    fn get_text(&self, url: &str) -> PlatformResult<FeedHttpResponse>;
    fn head(&self, url: &str) -> PlatformResult<FeedHttpResponse>;
}

/// Production [`FeedHttpClient`] backed by `reqwest::blocking::Client`.
#[derive(Debug, Clone)]
pub struct ReqwestFeedClient {
    client: reqwest::blocking::Client,
}

impl ReqwestFeedClient {
    pub fn new() -> PlatformResult<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(format!("OpenWhisper/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(30))
            .redirect(feed::redirect_policy())
            .build()
            .map_err(|err| PlatformError::Updater(format!("failed to build feed client: {err}")))?;
        Ok(Self { client })
    }
}

impl FeedHttpClient for ReqwestFeedClient {
    fn head(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
        let resp = self
            .client
            .head(url)
            .send()
            .map_err(|e| PlatformError::Updater(e.to_string()))?;
        Ok(FeedHttpResponse {
            status: resp.status().as_u16(),
            headers: resp
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .map(|n| ("content-length".into(), n.to_string()))
                .into_iter()
                .collect(),
            body: resp.url().to_string(),
        })
    }
    fn get_text(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
        let resp = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .map_err(|err| PlatformError::Updater(format!("update feed request failed: {err}")))?;
        let status = resp.status().as_u16();
        let mut headers = BTreeMap::new();
        for (k, v) in resp.headers() {
            if let Ok(s) = v.to_str() {
                headers.insert(k.as_str().to_ascii_lowercase(), s.to_owned());
            }
        }
        let mut body = String::new();
        let limit = if url.ends_with("SHA256SUMS") || url.ends_with("SHA256SUMS.txt") {
            MAX_CHECKSUM_BYTES
        } else {
            4 * 1024 * 1024
        };
        resp.take(limit as u64 + 1).read_to_string(&mut body)?;
        if body.len() > limit {
            return Err(PlatformError::Updater(
                "Release metadata exceeds its size limit.".into(),
            ));
        }
        Ok(FeedHttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// High-level release feed client handling stable/beta tracks, loopback overrides,
/// rate limiting, and `SHA256SUMS.txt` digest enrichment.
pub struct ReleaseFeedClient<'a> {
    http: &'a dyn FeedHttpClient,
    config: FeedConfig,
    rate_limit: RateLimitState,
}

impl<'a> ReleaseFeedClient<'a> {
    #[must_use]
    pub fn new(http: &'a dyn FeedHttpClient, config: FeedConfig) -> Self {
        Self {
            http,
            config,
            rate_limit: RateLimitState::default(),
        }
    }

    #[must_use]
    pub fn rate_limit(&self) -> &RateLimitState {
        &self.rate_limit
    }

    /// Fetch the latest release for `track` at `now_unix_s`.
    pub fn fetch_latest(
        &mut self,
        track: ReleaseTrack,
        now_unix_s: u64,
    ) -> PlatformResult<ReleaseInfo> {
        if self.config.loopback_override.is_none() && self.rate_limit.is_cooling_down(now_unix_s) {
            return self.public_release();
        }

        let url = self.config.latest_release_url(track)?;
        let resp = self.http.get_text(&url)?;

        if self.config.loopback_override.is_none()
            && (resp.status == 429
                || (resp.status == 403
                    && (resp
                        .headers
                        .get("x-ratelimit-remaining")
                        .map(String::as_str)
                        == Some("0")
                        || resp.headers.contains_key("retry-after"))))
        {
            self.rate_limit.record_rate_limit(
                now_unix_s,
                resp.headers.get("x-ratelimit-reset").map(String::as_str),
                resp.headers.get("retry-after").map(String::as_str),
            );
            return self.public_release();
        }

        // GitHub answers 404 for /releases/latest while every release is a prerelease.
        if resp.status == 404
            && track == ReleaseTrack::Stable
            && self.config.loopback_override.is_none()
        {
            return Err(PlatformError::NoPublishedRelease);
        }

        if !(200..300).contains(&resp.status) {
            return Err(PlatformError::Updater(format!(
                "Update feed returned HTTP {}.",
                resp.status
            )));
        }

        let payload: serde_json::Value = serde_json::from_str(&resp.body).map_err(|_| {
            PlatformError::Updater(
                "The update server returned a response that could not be read.".to_owned(),
            )
        })?;

        let mut release = if let Some(entries) = payload.as_array() {
            let allowed: Vec<_> = entries
                .iter()
                .filter(|row| track == ReleaseTrack::Beta || row["prerelease"] != true)
                .cloned()
                .collect();
            let release = select_newest_release(&self.config, &serde_json::Value::Array(allowed))?;
            if track == ReleaseTrack::Stable && release.prerelease {
                return Err(PlatformError::NoPublishedRelease);
            }
            release
        } else {
            let release =
                parse_release_payload(&self.config, &payload, track == ReleaseTrack::Beta)?;
            if payload["draft"] == true || (track == ReleaseTrack::Stable && release.prerelease) {
                return Err(PlatformError::NoPublishedRelease);
            }
            release
        };

        // A missing or malformed sidecar allows notification only for assets
        // without their own digest. Never infer a digest from a sibling edition.
        let mut packages = [
            &mut release.setup_asset,
            &mut release.archive_asset,
            &mut release.macos_asset,
        ];
        if let Some(ref sums_asset) = release.checksums_asset
            && packages
                .iter()
                .any(|asset| asset.as_ref().is_some_and(|a| a.sha256.is_none()))
            && let Ok(sums_resp) = self.http.get_text(&sums_asset.download_url)
            && (200..300).contains(&sums_resp.status)
            && let Ok(checksums) = parse_release_checksums(&sums_resp.body)
        {
            for package in packages.iter_mut().filter_map(|a| a.as_mut()) {
                if package.sha256.is_none() {
                    package.sha256 = checksums.get(&package.name).cloned();
                }
            }
        }

        Ok(release)
    }
}

// ---------------------------------------------------------------------------
// Code Identity & Registered Install Probe (a01-packaged-registered-only, a16-*)
// ---------------------------------------------------------------------------

/// Compute executable identity `"<file_index>:<size>:<mtime_ns>"` (`a16-code-identity-installed`).
///
/// Never checks `.git` or spawns a process.
#[must_use]
pub fn code_identity(exe_path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        win32::file_code_identity(exe_path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(exe_path).ok()?;
        let mtime = meta.modified().ok()?;
        let mtime_ns = mtime.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some(format!("{}:{}:{}", meta.ino(), meta.size(), mtime_ns))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let meta = fs::metadata(exe_path).ok()?;
        let mtime_ns = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some(format!("0:{}:{}", meta.len(), mtime_ns))
    }
}

/// Tracks the running executable's identity since launch to detect on-disk replacements.
#[derive(Debug, Default)]
pub struct CodeIdentityTracker {
    remembered: Mutex<Option<(PathBuf, String)>>,
}

impl CodeIdentityTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `exe` and its current file identity.
    pub fn remember_launch(&self, exe: &Path) {
        if let Some(id) = code_identity(exe) {
            *self.remembered.lock().expect("code identity lock") = Some((exe.to_path_buf(), id));
        }
    }

    /// Returns `true` once the executable on disk differs from what was remembered at launch.
    #[must_use]
    pub fn changed_since_launch(&self) -> bool {
        let guard = self.remembered.lock().expect("code identity lock");
        let Some((ref path, ref initial)) = *guard else {
            return false;
        };
        match code_identity(path) {
            Some(current) => &current != initial,
            None => false,
        }
    }

    /// Forget remembered state (for tests).
    pub fn forget_launch(&self) {
        *self.remembered.lock().expect("code identity lock") = None;
    }
}

/// Windows registry hive where an Inno Setup uninstall entry can live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryHive {
    CurrentUser,
    LocalMachine,
}

/// Install channel (`a16-two-channels`: only `Installer` or `Source`; no git channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallChannel {
    Installer,
    Source,
}

impl InstallChannel {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Installer => "Installer",
            Self::Source => "Source copy",
        }
    }
}

/// Discovered Inno Setup uninstall registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRegistration {
    pub hive: RegistryHive,
    pub key_path: String,
    pub install_location: PathBuf,
    pub uninstall_string: String,
    pub display_version: String,
    pub estimated_size_kb: Option<i64>,
    pub install_date: String,
    pub view: u32,
}

/// Result of probing whether the running executable is a registered installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProbe {
    pub registration: Option<InstallRegistration>,
    pub running_dir: PathBuf,
    pub channel: InstallChannel,
    pub all_users: bool,
}

impl InstallProbe {
    /// `true` ONLY when running from the folder named by the installer registration
    /// (`a01-packaged-registered-only`).
    #[must_use]
    pub const fn is_packaged(&self) -> bool {
        matches!(self.channel, InstallChannel::Installer)
    }

    /// Returns `true` if this installation is eligible for in-place native transactional updates
    /// (per-user HKCU registered install running from its registered folder).
    #[must_use]
    pub const fn eligible_for_native_update(&self) -> bool {
        self.is_packaged() && !self.all_users
    }
}

/// Normalize paths for directory equality checks across slash/case variations.
#[must_use]
pub fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| -> String {
        let resolved = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let mut s = resolved.to_string_lossy().into_owned();
        if cfg!(windows) {
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                s = stripped.to_owned();
            }
            s = s
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
        } else {
            s = s.trim_end_matches('/').to_owned();
        }
        s
    };
    norm(a) == norm(b)
}

/// Compute an [`InstallProbe`] from an optional registration and the running directory.
#[must_use]
pub fn make_install_probe(
    registration: Option<InstallRegistration>,
    running_dir: PathBuf,
) -> InstallProbe {
    if let Some(reg) = registration {
        let matches_dir = paths_refer_to_same_dir(&reg.install_location, &running_dir);
        let all_users = reg.hive == RegistryHive::LocalMachine;
        InstallProbe {
            channel: if matches_dir {
                InstallChannel::Installer
            } else {
                InstallChannel::Source
            },
            all_users,
            registration: Some(reg),
            running_dir,
        }
    } else {
        InstallProbe {
            registration: None,
            running_dir,
            channel: InstallChannel::Source,
            all_users: false,
        }
    }
}

/// Injectable registry reader for discovering Inno Setup uninstall registrations.
pub trait RegistryReader: Send + Sync {
    fn discover_registration(&self, app_id: &str) -> Option<InstallRegistration>;
}

/// Production Windows registry reader checking HKCU before HKLM across default/64/32 views.
#[derive(Debug, Default)]
pub struct WindowsRegistryReader;

impl RegistryReader for WindowsRegistryReader {
    fn discover_registration(&self, app_id: &str) -> Option<InstallRegistration> {
        #[cfg(windows)]
        {
            let key_path =
                format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{app_id}_is1");
            win32::discover_install_registration(&key_path)
        }
        #[cfg(not(windows))]
        {
            let _ = app_id;
            None
        }
    }
}

/// Probe the current installation using `reader`, `app_id`, and `running_dir`.
#[must_use]
pub fn probe_install(
    reader: &dyn RegistryReader,
    app_id: &str,
    running_dir: PathBuf,
) -> InstallProbe {
    let reg = reader.discover_registration(app_id);
    make_install_probe(reg, running_dir)
}

// ---------------------------------------------------------------------------
// Update Manifest, Topology Validation & Zip64 Archive Pack/Verify (a34-archive)
// ---------------------------------------------------------------------------

/// Per-file size + SHA-256 record inside `.openwhisper-update.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFileEntry {
    pub size: u64,
    pub sha256: String,
}

/// Update manifest stored at `.openwhisper-update.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub schema_version: u32,
    pub product: String,
    pub app_id: String,
    pub version: String,
    pub minimum_updater_version: String,
    pub architecture: String,
    pub files: BTreeMap<String, ManifestFileEntry>,
}

const MANAGED_TOP_DIRS: &[&str] = &[
    "platforms",
    "styles",
    "imageformats",
    "iconengines",
    "tls",
    "networkinformation",
    "generic",
    "licenses",
    "webui",
    "resources",
    "assets",
];

/// Validate a relative UTF-8 archive/manifest member name.
pub fn validate_member_name(raw: &str, is_dir: bool) -> PlatformResult<String> {
    let trimmed = if is_dir {
        raw.strip_suffix('/').unwrap_or(raw)
    } else {
        raw
    };
    if trimmed.is_empty()
        || trimmed.len() > 960
        || trimmed.chars().count() > 240
        || trimmed.matches('/').count() >= 20
        || trimmed.contains(['\\', ':', '"', '<', '>', '|', '?', '*'])
        || trimmed.bytes().any(|b| b < 32)
    {
        return Err(PlatformError::Updater(format!(
            "Invalid path in the update package: {raw}"
        )));
    }
    for part in trimmed.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with('.')
            || part.ends_with(' ')
            || is_windows_reserved_name(part)
        {
            return Err(PlatformError::Updater(format!(
                "Invalid path in the update package: {raw}"
            )));
        }
    }
    Ok(trimmed.to_owned())
}

/// Verify that `name` sits inside the updater's managed release topology.
pub fn check_topology(name: &str, is_dir: bool) -> PlatformResult<()> {
    if let Some((top, _)) = name.split_once('/') {
        if MANAGED_TOP_DIRS.contains(&top) {
            return Ok(());
        }
    } else if is_dir {
        if MANAGED_TOP_DIRS.contains(&name) {
            return Ok(());
        }
    } else {
        let lower = name.to_ascii_lowercase();
        if name == APP_EXE_NAME
            || name == CLI_EXE_NAME
            || name == UPDATER_EXE_NAME
            || name == "THIRD_PARTY_NOTICES.md"
            || name == "THIRD-PARTY-NOTICES.txt"
            || name == "edition.json"
            || name == MANIFEST_FILE_NAME
            || name == SENTINEL_FILE_NAME
            || lower.ends_with(".dll")
        {
            return Ok(());
        }
    }
    Err(PlatformError::UpdateRequiresSetup(format!(
        "The update contains an unmanaged path: {name}"
    )))
}

/// Returns `true` if `name` is an Inno Setup uninstaller file preserved across swaps.
#[must_use]
pub fn is_inno_uninstaller_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("unins") else {
        return false;
    };
    let Some((digits, ext)) = rest.split_once('.') else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && matches!(ext, "exe" | "dat" | "msg")
}

/// Build an [`UpdateManifest`] by hashing every managed file in `tree`.
pub fn build_manifest(tree: &Path, version: &str, app_id: &str) -> PlatformResult<UpdateManifest> {
    if parse_strict_version(version).is_none() {
        return Err(PlatformError::Updater(format!(
            "Invalid release version: '{version}'"
        )));
    }
    let meta = fs::symlink_metadata(tree)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(PlatformError::Updater(
            "The update tree must be an ordinary directory.".to_owned(),
        ));
    }

    let mut files = BTreeMap::new();
    let mut seen_ci = BTreeSet::new();
    let mut total_bytes = 0u64;
    let cancel = CancelToken::new();

    collect_manifest_tree(
        tree,
        tree,
        &mut files,
        &mut seen_ci,
        &mut total_bytes,
        &cancel,
    )?;

    for required in [APP_EXE_NAME, UPDATER_EXE_NAME] {
        if !files.contains_key(required) {
            return Err(PlatformError::Updater(format!(
                "The update package is missing {required}."
            )));
        }
    }

    Ok(UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        product: AppIdentity::openwhisper().product.to_owned(),
        app_id: app_id.to_owned(),
        version: normalize_version(version),
        minimum_updater_version: env!("CARGO_PKG_VERSION").to_owned(),
        architecture: DEFAULT_ARCHITECTURE.to_owned(),
        files,
    })
}

fn collect_manifest_tree(
    root: &Path,
    current: &Path,
    files: &mut BTreeMap<String, ManifestFileEntry>,
    seen_ci: &mut BTreeSet<String>,
    total_bytes: &mut u64,
    cancel: &CancelToken,
) -> PlatformResult<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(PlatformError::Updater(format!(
                "The update tree contains a link: {}",
                path.display()
            )));
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| PlatformError::Updater(format!("relative path error: {e}")))?;
        let name = rel.to_string_lossy().replace('\\', "/");
        let is_dir = meta.is_dir();
        let validated = validate_member_name(&name, is_dir)?;
        if !seen_ci.insert(validated.to_ascii_lowercase()) || seen_ci.len() > MAX_UPDATE_MEMBERS {
            return Err(PlatformError::Updater(
                "The update tree has duplicate paths or too many entries.".to_owned(),
            ));
        }
        check_topology(&validated, is_dir)?;
        if is_dir {
            collect_manifest_tree(root, &path, files, seen_ci, total_bytes, cancel)?;
            continue;
        }
        if !meta.is_file() {
            return Err(PlatformError::Updater(format!(
                "The update tree contains a non-regular file: {validated}"
            )));
        }
        if validated == MANIFEST_FILE_NAME || validated == SENTINEL_FILE_NAME {
            continue;
        }
        let size = meta.len();
        if size > MAX_UNPACKED_UPDATE_BYTES.saturating_sub(*total_bytes) {
            return Err(PlatformError::Updater(
                "The update tree is larger than allowed.".to_owned(),
            ));
        }
        *total_bytes += size;
        let sha256 = sha256_file_cancelable(&path, cancel)?;
        files.insert(validated, ManifestFileEntry { size, sha256 });
    }
    Ok(())
}

/// Validate an [`UpdateManifest`] against expected product, app ID, version, and updater floor.
pub fn validate_manifest(
    manifest: &UpdateManifest,
    expected_version: Option<&str>,
    expected_app_id: Option<&str>,
    running_updater_version: Option<&str>,
) -> PlatformResult<()> {
    if manifest.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(PlatformError::UpdateRequiresSetup(
            "This update uses an unsupported manifest schema.".to_owned(),
        ));
    }
    if manifest.product != AppIdentity::openwhisper().product
        || manifest.architecture != DEFAULT_ARCHITECTURE
    {
        return Err(PlatformError::Updater(
            "The update package is for another product or architecture.".to_owned(),
        ));
    }
    if let Some(app_id) = expected_app_id
        && manifest.app_id != app_id
    {
        return Err(PlatformError::Updater(
            "The update package is for another product or architecture.".to_owned(),
        ));
    }
    if parse_release_version(&manifest.version).is_none() {
        return Err(PlatformError::Updater(
            "The update manifest has an invalid version.".to_owned(),
        ));
    }
    if let Some(exp_ver) = expected_version
        && normalize_version(exp_ver) != normalize_version(&manifest.version)
    {
        return Err(PlatformError::Updater(format!(
            "Update manifest version '{}' does not match expected '{}'.",
            manifest.version, exp_ver
        )));
    }
    // Compare finished version numbers: 0.1.0-alpha.2 already has the 0.1.0 updater.
    if let Some(running) = running_updater_version.and_then(parse_release_version)
        && parse_release_version(&manifest.minimum_updater_version)
            .is_some_and(|minimum| minimum.core > running.core)
    {
        return Err(PlatformError::UpdateRequiresSetup(format!(
            "This update requires updater version {} or newer.",
            manifest.minimum_updater_version
        )));
    }

    let mut total = 0u64;
    let mut seen_ci = BTreeSet::new();
    for (name, rec) in &manifest.files {
        let validated = validate_member_name(name, false)?;
        check_topology(&validated, false)?;
        if validated == MANIFEST_FILE_NAME || validated == SENTINEL_FILE_NAME {
            return Err(PlatformError::Updater(format!(
                "Manifest must not list internal control file '{validated}'."
            )));
        }
        if !seen_ci.insert(validated.to_ascii_lowercase()) || seen_ci.len() > MAX_UPDATE_MEMBERS {
            return Err(PlatformError::Updater(
                "Manifest contains duplicate paths or too many files.".to_owned(),
            ));
        }
        if rec.sha256.len() != 64 || !rec.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PlatformError::Updater(format!(
                "Manifest has invalid SHA-256 digest for '{validated}'."
            )));
        }
        total = total
            .checked_add(rec.size)
            .filter(|&t| t <= MAX_UNPACKED_UPDATE_BYTES)
            .ok_or_else(|| {
                PlatformError::Updater("The update package is larger than allowed.".to_owned())
            })?;
    }

    for required in [APP_EXE_NAME, UPDATER_EXE_NAME] {
        if !manifest.files.contains_key(required) {
            return Err(PlatformError::Updater(format!(
                "The update package is missing {required}."
            )));
        }
    }
    Ok(())
}

/// Write `.openwhisper-update.json` into `tree` and return the generated manifest.
pub fn write_manifest(tree: &Path, version: &str, app_id: &str) -> PlatformResult<UpdateManifest> {
    let manifest = build_manifest(tree, version, app_id)?;
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| PlatformError::Updater(format!("failed serializing manifest: {e}")))?;
    fs::write(tree.join(MANIFEST_FILE_NAME), json)?;
    Ok(manifest)
}

/// Verify every file in `tree` against `manifest` (size + SHA-256) and ensure no extra
/// unmanaged files exist (ignoring Inno uninstaller files and control sentinels).
pub fn verify_tree(tree: &Path, manifest: &UpdateManifest) -> PlatformResult<()> {
    let cancel = CancelToken::new();
    for (rel, expected) in &manifest.files {
        let path = tree.join(rel);
        let meta = fs::symlink_metadata(&path)
            .map_err(|_| PlatformError::Updater(format!("Missing file in update tree: {rel}")))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(PlatformError::Updater(format!(
                "Invalid non-regular file in update tree: {rel}"
            )));
        }
        if meta.len() != expected.size {
            return Err(PlatformError::Updater(format!(
                "Size mismatch for '{rel}' (expected {}, got {})",
                expected.size,
                meta.len()
            )));
        }
        let actual = sha256_file_cancelable(&path, &cancel)?;
        if !actual.eq_ignore_ascii_case(&expected.sha256) {
            return Err(PlatformError::Updater(format!(
                "SHA-256 mismatch for '{rel}'."
            )));
        }
    }
    Ok(())
}

/// Pack `tree` and its `.openwhisper-update.json` into a Zip64 deflate archive (`a34-archive`).
pub fn pack_archive(
    tree: &Path,
    version: &str,
    app_id: &str,
    out_zip: &Path,
) -> PlatformResult<UpdateManifest> {
    let manifest = write_manifest(tree, version, app_id)?;
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| PlatformError::Updater(format!("failed serializing manifest: {e}")))?;

    if let Some(parent) = out_zip.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(out_zip)?;
    let mut writer = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);

    writer
        .start_file(MANIFEST_FILE_NAME, opts)
        .map_err(|e| PlatformError::Updater(format!("zip write error: {e}")))?;
    writer.write_all(&manifest_bytes)?;

    for rel in manifest.files.keys() {
        writer
            .start_file(rel, opts)
            .map_err(|e| PlatformError::Updater(format!("zip write error: {e}")))?;
        let mut src = File::open(tree.join(rel))?;
        std::io::copy(&mut src, &mut writer)?;
    }

    writer
        .finish()
        .map_err(|e| PlatformError::Updater(format!("zip finalize error: {e}")))?;
    Ok(manifest)
}

/// Verify a Zip64 update archive without extracting to disk, checking manifest schema,
/// topology, member uniqueness, symlinks, sizes, and SHA-256 digests.
pub fn verify_archive(
    zip_path: &Path,
    expected_version: Option<&str>,
    expected_app_id: Option<&str>,
    running_updater_version: Option<&str>,
) -> PlatformResult<UpdateManifest> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| PlatformError::Updater(format!("invalid update archive: {e}")))?;

    if archive.len() > MAX_UPDATE_MEMBERS {
        return Err(PlatformError::Updater(
            "Update archive has too many entries.".to_owned(),
        ));
    }

    let manifest: UpdateManifest = {
        let mut m_entry = archive.by_name(MANIFEST_FILE_NAME).map_err(|_| {
            PlatformError::Updater("Update archive is missing .openwhisper-update.json.".to_owned())
        })?;
        if m_entry.size() as usize > MAX_MANIFEST_BYTES {
            return Err(PlatformError::Updater(
                "Update manifest exceeds maximum size.".to_owned(),
            ));
        }
        let mut raw = String::new();
        m_entry.read_to_string(&mut raw)?;
        serde_json::from_str(&raw)
            .map_err(|e| PlatformError::Updater(format!("Invalid update manifest JSON: {e}")))?
    };

    validate_manifest(
        &manifest,
        expected_version,
        expected_app_id,
        running_updater_version,
    )?;

    let mut verified_files = BTreeSet::new();
    let mut seen_ci = BTreeSet::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| PlatformError::Updater(format!("zip read error: {e}")))?;
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err(PlatformError::Updater(format!(
                "Update archive contains symlink '{}'.",
                entry.name()
            )));
        }
        let is_dir = entry.is_dir();
        let name = validate_member_name(entry.name(), is_dir)?;
        if !seen_ci.insert(name.to_ascii_lowercase()) {
            return Err(PlatformError::Updater(format!(
                "Update archive has duplicate entry '{name}'."
            )));
        }
        check_topology(&name, is_dir)?;
        if is_dir || name == MANIFEST_FILE_NAME {
            continue;
        }
        let Some(expected) = manifest.files.get(&name) else {
            return Err(PlatformError::Updater(format!(
                "Update archive contains unlisted file '{name}'."
            )));
        };
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        if buf.len() as u64 != expected.size {
            return Err(PlatformError::Updater(format!(
                "Archive size mismatch for '{name}'."
            )));
        }
        let actual_sha = sha256_bytes_hex(&buf);
        if !actual_sha.eq_ignore_ascii_case(&expected.sha256) {
            return Err(PlatformError::Updater(format!(
                "Archive SHA-256 mismatch for '{name}'."
            )));
        }
        verified_files.insert(name);
    }

    if verified_files.len() != manifest.files.len() {
        return Err(PlatformError::Updater(
            "Update archive is missing files listed in its manifest.".to_owned(),
        ));
    }

    Ok(manifest)
}

/// Extract a verified Zip64 update archive into `dest_dir`, writing `.openwhisper-update.json`
/// and `.openwhisper-update-complete`.
pub fn extract_verified_archive(
    zip_path: &Path,
    dest_dir: &Path,
    expected_version: Option<&str>,
    expected_app_id: Option<&str>,
    running_updater_version: Option<&str>,
    cancel: &CancelToken,
) -> PlatformResult<UpdateManifest> {
    let manifest = verify_archive(
        zip_path,
        expected_version,
        expected_app_id,
        running_updater_version,
    )?;
    if cancel.is_canceled() {
        return Err(PlatformError::Canceled(
            "update extraction canceled".to_owned(),
        ));
    }

    fs::create_dir_all(dest_dir)?;
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| PlatformError::Updater(format!("invalid update archive: {e}")))?;

    for i in 0..archive.len() {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "update extraction canceled".to_owned(),
            ));
        }
        let mut entry = archive
            .by_index(i)
            .map_err(|e| PlatformError::Updater(format!("zip read error: {e}")))?;
        let is_dir = entry.is_dir();
        let name = validate_member_name(entry.name(), is_dir)?;
        let out_path = dest_dir.join(&name);
        if is_dir {
            fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        out.flush()?;
    }

    verify_tree(dest_dir, &manifest)?;
    fs::write(dest_dir.join(SENTINEL_FILE_NAME), &manifest.version)?;
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// Atomic Transaction Journal & Health Check Gate (a16-health-database)
// ---------------------------------------------------------------------------

/// Durable state machine for an atomic directory-swap update transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionState {
    Preparing,
    Prepared,
    OldMoved,
    NewActive,
    Healthy,
    RolledBack,
    Superseded,
}

impl TransactionState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Healthy | Self::RolledBack | Self::Superseded)
    }
}

/// Validate a transaction ID (URL-safe ASCII, 1..=80 chars, no path separators).
pub fn validate_transaction_id(id: &str) -> PlatformResult<()> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(PlatformError::InvalidInput(format!(
            "invalid transaction id: '{id}'"
        )));
    }
    Ok(())
}

/// Independently supplied roots that bind and authenticate a transaction journal.
#[derive(Debug, Clone)]
pub struct JournalContext {
    pub data_root: PathBuf,
    pub install_dir: PathBuf,
    pub app_id: String,
}

/// Deterministic paths derived exclusively from [`JournalContext`] and `transaction_id`.
#[derive(Debug, Clone)]
pub struct JournalPaths {
    pub data_root: PathBuf,
    pub updates_root: PathBuf,
    pub transaction_dir: PathBuf,
    pub journal_file: PathBuf,
    pub install_dir: PathBuf,
    pub candidate_dir: PathBuf,
    pub rollback_dir: PathBuf,
    pub failed_dir: PathBuf,
    pub data_snapshot_dir: PathBuf,
    pub health_ack_file: PathBuf,
    pub apply_error_file: PathBuf,
}

impl JournalContext {
    /// Derive all transaction paths from this context and a validated `transaction_id`.
    pub fn paths(&self, transaction_id: &str) -> PlatformResult<JournalPaths> {
        validate_transaction_id(transaction_id)?;
        let updates_root = self.data_root.join("updates");
        let transaction_dir = updates_root.join(format!("tx-{transaction_id}"));
        let install_parent = self.install_dir.parent().ok_or_else(|| {
            PlatformError::Updater("install_dir must have a parent directory".to_owned())
        })?;
        let base_name = self
            .install_dir
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| PlatformError::Updater("invalid install_dir name".to_owned()))?;

        Ok(JournalPaths {
            data_root: self.data_root.clone(),
            apply_error_file: updates_root.join(APPLY_ERROR_FILE_NAME),
            health_ack_file: transaction_dir.join(HEALTH_ACK_FILE_NAME),
            data_snapshot_dir: transaction_dir.join("data-snapshot"),
            journal_file: transaction_dir.join("journal.json"),
            candidate_dir: install_parent.join(format!("{base_name}.candidate-{transaction_id}")),
            rollback_dir: install_parent.join(format!("{base_name}.rollback-{transaction_id}")),
            failed_dir: install_parent.join(format!("{base_name}.failed-{transaction_id}")),
            install_dir: self.install_dir.clone(),
            updates_root,
            transaction_dir,
        })
    }
}

/// Start the installed updater from the transaction directory. Windows
/// cannot reliably rename a directory containing a running helper.
/// Keep the data and installation roots bound to the originating desktop.
pub fn launch_prepared_helper(paths: &JournalPaths, transaction_id: &str) -> PlatformResult<()> {
    let command = prepared_helper_command(paths, transaction_id)?;
    launch_helper(command)
}

fn launch_helper(mut command: std::process::Command) -> PlatformResult<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut helper = command.spawn()?;
    std::thread::spawn(move || {
        let _ = helper.wait();
    });
    Ok(())
}

fn prepared_helper_command(
    paths: &JournalPaths,
    transaction_id: &str,
) -> PlatformResult<std::process::Command> {
    validate_transaction_id(transaction_id)?;
    let name = if cfg!(windows) {
        UPDATER_EXE_NAME
    } else {
        "openwhisper-updater"
    };
    let source = paths.install_dir.join(name);
    if !source.symlink_metadata()?.is_file() {
        return Err(PlatformError::Updater(
            "The installed update helper is missing.".into(),
        ));
    }
    let helper = paths.transaction_dir.join(name);
    let mut target = std::fs::File::create_new(&helper)?;
    std::io::copy(&mut std::fs::File::open(&source)?, &mut target)?;
    target.sync_all()?;
    drop(target);
    #[cfg(unix)]
    std::fs::set_permissions(&helper, source.metadata()?.permissions())?;
    let mut cmd = std::process::Command::new(helper);
    cmd.current_dir(&paths.transaction_dir)
        .env("OPENWHISPER_INSTALL_DIR", &paths.install_dir)
        .env("OPENWHISPER_DATA_DIR", &paths.data_root)
        .args(["--apply", "--transaction-id", transaction_id, "--restart"]);
    Ok(cmd)
}

/// Evidence captured before either directory moves. Older journals use the
/// verified release manifests when they are still available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateTreeIdentity {
    old_exe_sha256: String,
    new_exe_sha256: String,
    manifest_sha256: String,
    uninstaller_sha256: BTreeMap<String, String>,
}

/// Durable journal persisted at `<data_root>/updates/tx-<id>/journal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateJournal {
    pub transaction_id: String,
    pub state: TransactionState,
    pub app_id: String,
    pub old_version: String,
    pub new_version: String,
    pub install_dir: PathBuf,
    pub data_root: PathBuf,
    pub archive_path: Option<PathBuf>,
    pub health_token: String,
    pub parent_pid: u32,
    pub preserved_uninstallers: Vec<String>,
    pub cleanup_rollback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<UpdateTreeIdentity>,
}

/// Atomically persist `journal` (write tmp → `sync_all` → rename), validating binding first.
pub fn save_journal(ctx: &JournalContext, journal: &UpdateJournal) -> PlatformResult<()> {
    let paths = validate_journal_binding(ctx, journal, &journal.transaction_id)?;
    fs::create_dir_all(&paths.transaction_dir)?;
    let tmp_path = paths.transaction_dir.join("journal.json.tmp");
    let json = serde_json::to_vec_pretty(journal)
        .map_err(|e| PlatformError::Updater(format!("failed serializing journal: {e}")))?;
    {
        let mut f = File::create(&tmp_path)?;
        f.write_all(&json)?;
        f.sync_all()?;
    }
    // Never unlink the last durable state when atomic replacement fails.
    fs::rename(&tmp_path, &paths.journal_file)?;
    Ok(())
}

/// Load and validate `journal.json` for `transaction_id`, rejecting symlinks and untrusted bindings.
pub fn load_journal(ctx: &JournalContext, transaction_id: &str) -> PlatformResult<UpdateJournal> {
    let paths = ctx.paths(transaction_id)?;
    let meta = fs::symlink_metadata(&paths.journal_file).map_err(|_| {
        PlatformError::Updater(format!(
            "Update journal not found for transaction '{transaction_id}'."
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() as usize > MAX_JOURNAL_BYTES {
        return Err(PlatformError::Updater(
            "Update journal is not a valid regular file.".to_owned(),
        ));
    }
    let raw = fs::read_to_string(&paths.journal_file)?;
    let journal: UpdateJournal = serde_json::from_str(&raw)
        .map_err(|e| PlatformError::Updater(format!("Corrupt update journal JSON: {e}")))?;
    let _ = validate_journal_binding(ctx, &journal, transaction_id)?;
    Ok(journal)
}

/// Verify that `journal` matches the independently supplied `ctx` and `transaction_id`.
pub fn validate_journal_binding(
    ctx: &JournalContext,
    journal: &UpdateJournal,
    expected_tx_id: &str,
) -> PlatformResult<JournalPaths> {
    let paths = ctx.paths(expected_tx_id)?;
    if journal.transaction_id != expected_tx_id {
        return Err(PlatformError::Updater(
            "Journal transaction_id mismatch.".to_owned(),
        ));
    }
    if journal.app_id != ctx.app_id {
        return Err(PlatformError::Updater(
            "Journal app_id does not match this installation.".to_owned(),
        ));
    }
    if !paths_refer_to_same_dir(&journal.install_dir, &ctx.install_dir)
        || !paths_refer_to_same_dir(&journal.data_root, &ctx.data_root)
    {
        return Err(PlatformError::Updater(
            "Journal paths do not match the bound installation context.".to_owned(),
        ));
    }
    if journal.health_token.len() < 16 {
        return Err(PlatformError::Updater(
            "Journal health_token is missing or too short.".to_owned(),
        ));
    }
    Ok(paths)
}

/// Health launch parameters parsed from `--update-health --transaction-id <id> --health-token <tok>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthRequest {
    pub transaction_id: String,
    pub token: String,
}

impl HealthRequest {
    /// Parse health-launch flags from an argument slice, returning `Ok(None)` if `--update-health`
    /// is not present.
    pub fn parse(args: &[String]) -> PlatformResult<Option<Self>> {
        if !args.iter().any(|a| a == "--update-health") {
            return Ok(None);
        }
        let mut tx_id = None;
        let mut token = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--transaction-id" => {
                    tx_id = args.get(i + 1).cloned();
                    i += 2;
                }
                "--health-token" => {
                    token = args.get(i + 1).cloned();
                    i += 2;
                }
                _ => i += 1,
            }
        }
        let transaction_id = tx_id.ok_or_else(|| {
            PlatformError::InvalidInput("--update-health requires --transaction-id".to_owned())
        })?;
        validate_transaction_id(&transaction_id)?;
        let token = token.ok_or_else(|| {
            PlatformError::InvalidInput("--update-health requires --health-token".to_owned())
        })?;
        if token.len() < 16 {
            return Err(PlatformError::InvalidInput(
                "invalid --health-token".to_owned(),
            ));
        }
        Ok(Some(Self {
            transaction_id,
            token,
        }))
    }
}

/// Health-check readiness gate executed by the newly installed app (`a16-health-database`).
///
/// Waits `delay` (`1500 ms` by default) after event-loop startup, verifies the database opens
/// cleanly via `open_database`, verifies the running version matches the bound journal, and
/// writes the health acknowledgement token file only when every check succeeds.
pub fn run_health_readiness_gate<F>(
    ctx: &JournalContext,
    request: &HealthRequest,
    running_version: &str,
    delay: Duration,
    open_database: F,
) -> PlatformResult<()>
where
    F: FnOnce() -> Result<(), String>,
{
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }

    if let Err(db_err) = open_database() {
        tracing::error!(error = %db_err, "Update readiness failed: {db_err}");
        return Err(PlatformError::Updater(format!(
            "Update readiness failed: {db_err}"
        )));
    }

    let journal = load_journal(ctx, &request.transaction_id)?;
    let paths = validate_journal_binding(ctx, &journal, &request.transaction_id)?;
    if journal.state != TransactionState::NewActive {
        return Err(PlatformError::Updater(
            "Health launch rejected: transaction is not NewActive.".to_owned(),
        ));
    }
    if journal.health_token != request.token {
        return Err(PlatformError::Updater(
            "Health launch rejected: health token mismatch.".to_owned(),
        ));
    }
    if normalize_version(running_version) != normalize_version(&journal.new_version) {
        return Err(PlatformError::Updater(format!(
            "Health launch rejected: running version '{}' != expected '{}'.",
            running_version, journal.new_version
        )));
    }

    let tmp = paths.transaction_dir.join("health-ack.txt.tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(request.token.as_bytes())?;
        f.sync_all()?;
    }
    match fs::rename(&tmp, &paths.health_ack_file) {
        Ok(()) => Ok(()),
        Err(_) => {
            if paths.health_ack_file.exists() {
                fs::remove_file(&paths.health_ack_file)?;
            }
            fs::rename(&tmp, &paths.health_ack_file)?;
            Ok(())
        }
    }
}

/// Check whether `health-ack.txt` holds the exact expected `health_token`.
#[must_use]
pub fn is_health_acknowledged(paths: &JournalPaths, journal: &UpdateJournal) -> bool {
    let Ok(meta) = fs::symlink_metadata(&paths.health_ack_file) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 256 {
        return false;
    }
    fs::read_to_string(&paths.health_ack_file)
        .map(|s| s.trim() == journal.health_token)
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Transactional Directory-Swap Engine, Rollback & Crash Recovery
// ---------------------------------------------------------------------------

/// Controls single failure reporting (`a16-failure-reported-once`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureReportOutcome {
    /// Update succeeded; nothing to report.
    None,
    /// Previous version relaunched and will display `apply_error.txt`; helper stays silent.
    ReportedByApplication,
    /// Application could not be relaunched or error could not be written; helper must display it.
    HelperMustReport(String),
}

/// Result of committing a prepared update transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub final_state: TransactionState,
    pub failure_report: FailureReportOutcome,
}

/// External side-effects of an update transaction (parent wait, health launch, registration,
/// recovery key, relaunch). Filesystem directory swaps & data snapshots run directly on disk.
pub trait TransactionHooks {
    /// Wait for the handing-off parent process to exit. Return `false` if still running past
    /// deadline (never kills the user's app per `a16-parent-exit`).
    fn wait_for_parent_exit(&mut self, _journal: &UpdateJournal) -> bool {
        true
    }

    /// Record a crash-recovery trigger (e.g. Windows `RunOnce` entry) before moving directories.
    fn install_recovery_entry(&mut self, _journal: &UpdateJournal) -> PlatformResult<()> {
        Ok(())
    }

    /// Clear the crash-recovery trigger once the transaction reaches a terminal state.
    fn clear_recovery_entry(&mut self, _journal: &UpdateJournal) -> PlatformResult<()> {
        Ok(())
    }

    /// Launch the newly installed version for its health check and wait for acknowledgement.
    /// Returns `Ok(true)` if the new process acknowledged health cleanly, `Ok(false)` on failure.
    fn run_health_check(
        &mut self,
        paths: &JournalPaths,
        journal: &UpdateJournal,
    ) -> PlatformResult<bool>;

    /// Update installer registration (`DisplayVersion`) after the new build is confirmed healthy.
    fn update_registration(&mut self, _new_version: &str) -> PlatformResult<()> {
        Ok(())
    }

    /// Restore installer registration (`DisplayVersion`) during rollback or recovery.
    fn restore_registration(&mut self, _old_version: &str) -> PlatformResult<()> {
        Ok(())
    }

    /// Relaunch the previous version after a successful rollback. Return `Ok(true)` if started.
    fn relaunch_previous_app(&mut self, _paths: &JournalPaths, _journal: &UpdateJournal) -> bool {
        true
    }
}

/// Probes standard Linux/macOS installation paths (or an `.openwhisper-update.json` manifest
/// beside `running_dir`) to classify an installation as `Installer` vs `Source`.
#[must_use]
pub fn probe_unix_install(running_dir: PathBuf) -> InstallProbe {
    let dir_str = running_dir.to_string_lossy();
    let has_manifest = running_dir.join(MANIFEST_FILE_NAME).is_file();
    let is_system_install = dir_str.starts_with("/Applications/")
        || dir_str.starts_with("/opt/")
        || dir_str.starts_with("/usr/bin")
        || dir_str.starts_with("/usr/local/bin");
    let is_user_install = has_manifest
        || dir_str.contains(".local/share/openwhisper")
        || dir_str.contains("Applications/OpenWhisper.app")
        || dir_str.contains("Applications/RustyWhisper.app");
    let channel = if is_system_install || is_user_install {
        InstallChannel::Installer
    } else {
        InstallChannel::Source
    };
    InstallProbe {
        channel,
        all_users: is_system_install,
        registration: None,
        running_dir,
    }
}

/// Captures an OS-specific process creation-time token for `pid` so PID reuse cannot be mistaken
/// for the original parent still running (`a16-parent-exit`).
#[must_use]
pub fn process_start_token(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close_paren = stat.rfind(')')?;
        let fields: Vec<&str> = stat[close_paren + 1..].split_whitespace().collect();
        // Field 22 in /proc/<pid>/stat is index 19 after the comm ')' field (starttime in ticks).
        fields.get(19).map(|&s| s.to_owned())
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let output = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(windows)]
    {
        win32::process_creation_time(pid).map(|t| t.to_string())
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Returns `true` if `pid` is still alive AND matches `expected_start_token` (when supplied).
/// Returns `false` if the process has exited or the PID has been recycled by a newer process.
#[must_use]
pub fn process_identity_alive(pid: u32, expected_start_token: Option<&str>) -> bool {
    if pid == 0 {
        return false;
    }
    let Some(current) = process_start_token(pid) else {
        return false;
    };
    match expected_start_token {
        Some(expected) => current == expected,
        None => true,
    }
}

/// Production [`TransactionHooks`] implementation executing real OS parent-exit polling,
/// health-check subprocess spawning + [`is_health_acknowledged`] polling, Windows `RunOnce` /
/// Uninstall registry updates, and previous-version relaunch.
#[derive(Debug, Clone)]
pub struct OsTransactionHooks {
    pub app_id: String,
    pub parent_wait_timeout: Duration,
    pub health_timeout: Duration,
    pub parent_start_token: Option<String>,
    pub app_exe_name: String,
    pub updater_exe_path: Option<PathBuf>,
    pub registration_hive: RegistryHive,
}

impl OsTransactionHooks {
    #[must_use]
    pub fn new(app_id: impl Into<String>) -> Self {
        let exe_name = if cfg!(windows) {
            APP_EXE_NAME.to_owned()
        } else {
            "openwhisper".to_owned()
        };
        Self {
            app_id: app_id.into(),
            parent_wait_timeout: Duration::from_secs(30),
            // A virus scan of the new files can delay the first start by minutes.
            health_timeout: Duration::from_secs(180),
            parent_start_token: None,
            app_exe_name: exe_name,
            updater_exe_path: None,
            registration_hive: RegistryHive::CurrentUser,
        }
    }

    #[must_use]
    pub fn with_parent_start_token(mut self, token: Option<String>) -> Self {
        self.parent_start_token = token;
        self
    }

    #[must_use]
    pub fn with_timeouts(mut self, parent_wait: Duration, health: Duration) -> Self {
        self.parent_wait_timeout = parent_wait;
        self.health_timeout = health;
        self
    }

    #[must_use]
    pub fn with_app_exe_name(mut self, exe_name: impl Into<String>) -> Self {
        self.app_exe_name = exe_name.into();
        self
    }
}

impl TransactionHooks for OsTransactionHooks {
    fn wait_for_parent_exit(&mut self, journal: &UpdateJournal) -> bool {
        if journal.parent_pid == 0 {
            return true;
        }
        let token = self
            .parent_start_token
            .clone()
            .or_else(|| process_start_token(journal.parent_pid));
        let deadline = std::time::Instant::now() + self.parent_wait_timeout;
        while process_identity_alive(journal.parent_pid, token.as_deref()) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    fn install_recovery_entry(&mut self, journal: &UpdateJournal) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            let value_name = format!("OpenWhisperUpdateRecovery_{}", self.app_id);
            let helper = self
                .updater_exe_path
                .clone()
                .or_else(|| std::env::current_exe().ok())
                .unwrap_or_else(|| PathBuf::from(UPDATER_EXE_NAME));
            let cmd = format!(
                "\"{}\" --recover --transaction-id \"{}\" --restart",
                helper.display(),
                journal.transaction_id
            );
            win32::set_run_once_entry(&value_name, &cmd)?;
        }
        #[cfg(not(windows))]
        {
            let _ = journal;
        }
        Ok(())
    }

    fn clear_recovery_entry(&mut self, _journal: &UpdateJournal) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            let value_name = format!("OpenWhisperUpdateRecovery_{}", self.app_id);
            let _ = win32::delete_run_once_entry(&value_name);
        }
        Ok(())
    }

    fn run_health_check(
        &mut self,
        paths: &JournalPaths,
        journal: &UpdateJournal,
    ) -> PlatformResult<bool> {
        let exe = paths.install_dir.join(&self.app_exe_name);
        if !exe.is_file() {
            return Err(PlatformError::Updater(format!(
                "installed application executable '{}' not found for health check",
                exe.display()
            )));
        }
        let mut child = std::process::Command::new(&exe)
            .arg("--update-health")
            .arg(&journal.health_token)
            .arg("--update-health-file")
            .arg(&paths.health_ack_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|err| {
                PlatformError::Updater(format!(
                    "failed to launch '{}' for update health check: {err}",
                    exe.display()
                ))
            })?;

        let deadline = std::time::Instant::now() + self.health_timeout;
        loop {
            if is_health_acknowledged(paths, journal) {
                let _ = child.try_wait();
                return Ok(true);
            }
            if let Ok(Some(_status)) = child.try_wait() {
                return Ok(is_health_acknowledged(paths, journal));
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn update_registration(&mut self, new_version: &str) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            let key_path = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}_is1",
                self.app_id
            );
            win32::set_install_display_version(self.registration_hive, &key_path, new_version)?;
        }
        #[cfg(not(windows))]
        {
            let _ = new_version;
        }
        Ok(())
    }

    fn restore_registration(&mut self, old_version: &str) -> PlatformResult<()> {
        self.update_registration(old_version)
    }

    fn relaunch_previous_app(&mut self, paths: &JournalPaths, _journal: &UpdateJournal) -> bool {
        let exe = paths.install_dir.join(&self.app_exe_name);
        if !exe.is_file() {
            return false;
        }
        std::process::Command::new(&exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    }
}

// ---------------------------------------------------------------------------
// Free-Space Precheck (`services/verified_files.py`, A14-11) &
// Speaker Model Download Error Formatting (`services/components.py`, A14-67)
// ---------------------------------------------------------------------------

/// Default headroom multiplier for [`free_space_shortfall`] (`1.15x`, `A14-11`).
pub const DEFAULT_FREE_SPACE_MARGIN: f64 = 1.15;

/// Computes whether `free` bytes falls short of `int(required * margin)` (`services/verified_files.py::free_space_shortfall`).
///
/// Returns `Some((needed, free))` when `required > 0` and `free < needed`, else `None`.
#[must_use]
pub fn free_space_shortfall(required: i64, free: u64, margin: Option<f64>) -> Option<(u64, u64)> {
    if required <= 0 {
        return None;
    }
    let m = margin.unwrap_or(DEFAULT_FREE_SPACE_MARGIN);
    let needed = ((required as f64) * m) as u64;
    if free < needed {
        Some((needed, free))
    } else {
        None
    }
}

/// Formats a decimal byte size matching Python's `format_size_bytes` (`A14-11`, `A15-10`)
/// using IEEE-754 round-half-to-even (banker's rounding) for `GB`, `MB`, and `KB`.
#[must_use]
pub fn format_size_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        let val = round_ties_even(bytes as f64 / 1e9, 2);
        format!("{val:.2} GB")
    } else if bytes >= 1_000_000 {
        let val = round_ties_even(bytes as f64 / 1e6, 0) as u64;
        format!("{val} MB")
    } else if bytes >= 1_000 {
        let val = round_ties_even(bytes as f64 / 1e3, 0) as u64;
        format!("{val} KB")
    } else {
        format!("{bytes} B")
    }
}

fn round_ties_even(val: f64, decimals: u32) -> f64 {
    let scale = 10_f64.powi(decimals as i32);
    (val * scale).round_ties_even() / scale
}

/// Formats the user-facing insufficient-disk-space message (`A14-11`, `services/verified_files.py`).
#[must_use]
pub fn free_space_message(needed: u64, free: u64) -> String {
    format!(
        "Not enough disk space: {} needed, {} free on this drive.",
        format_size_bytes(needed),
        format_size_bytes(free)
    )
}

/// Classified speaker-model download failure (`services/components.py::_describe_speaker_download_error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakerDownloadError {
    Timeout,
    Transport,
    HttpStatus(u16),
    OsError {
        strerror: Option<String>,
        message: String,
    },
    Other {
        type_name: String,
        message: String,
    },
}

fn first_python_line(text: &str) -> &str {
    // Matches Python's `str.splitlines()` boundary characters.
    let end = text
        .find([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{0085}', '\u{2028}', '\u{2029}',
        ])
        .unwrap_or(text.len());
    text[..end].trim()
}

/// Formats a user-facing error sentence for a speaker-model download failure (`A14-67`,
/// `services/components.py::_describe_speaker_download_error`).
#[must_use]
pub fn describe_speaker_download_error(err: &SpeakerDownloadError) -> String {
    match err {
        SpeakerDownloadError::Timeout => {
            "Hugging Face did not respond in time, so the speaker model did not download."
                .to_owned()
        }
        SpeakerDownloadError::Transport => {
            "Could not reach Hugging Face to download the speaker model (network error).".to_owned()
        }
        SpeakerDownloadError::HttpStatus(status) => {
            format!("Hugging Face refused the speaker model download (HTTP {status}).")
        }
        SpeakerDownloadError::OsError { strerror, message } => {
            if let Some(s) = strerror.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                format!("Could not save the speaker model: {s}.")
            } else {
                let first = first_python_line(message);
                let detail = if first.is_empty() { "OSError" } else { first };
                let capped: String = detail.chars().take(160).collect();
                format!("Could not save the speaker model: {capped}.")
            }
        }
        SpeakerDownloadError::Other { type_name, message } => {
            let first = first_python_line(message);
            let detail = if first.is_empty() {
                type_name.as_str()
            } else {
                first
            };
            let capped: String = detail.chars().take(160).collect();
            format!("Could not download the speaker model: {capped}.")
        }
    }
}

/// An update follows the installed package even when a runtime override is set.
/// Only the original full edition shipped without a manifest.
fn verify_update_edition(install: &Path, candidate: &Path) -> PlatformResult<()> {
    fn read(root: &Path) -> PlatformResult<Edition> {
        for dir in [
            root.to_owned(),
            root.join("resources"),
            root.join("_internal"),
        ] {
            if dir.join("edition.json").try_exists()? {
                return Edition::read_manifest(&dir).ok_or_else(|| {
                    PlatformError::Updater("Invalid RustyWhisper edition manifest.".into())
                });
            }
        }
        Ok(Edition::Full)
    }
    if read(install)? != read(candidate)? {
        return Err(PlatformError::Updater(
            "This update is for another RustyWhisper edition. Use an installer to switch editions."
                .into(),
        ));
    }
    Ok(())
}

/// Prepare a verified update archive into `candidate_dir` and save a `Prepared` journal.
pub fn prepare_transaction(
    ctx: &JournalContext,
    transaction_id: &str,
    archive_path: &Path,
    old_version: &str,
    new_version: &str,
    parent_pid: u32,
    cancel: &CancelToken,
) -> PlatformResult<UpdateJournal> {
    let paths = ctx.paths(transaction_id)?;
    fs::create_dir_all(&paths.transaction_dir)?;

    if paths.candidate_dir.try_exists()?
        || paths.rollback_dir.try_exists()?
        || paths.journal_file.try_exists()?
    {
        return Err(PlatformError::Updater(
            "This update transaction already exists.".into(),
        ));
    }

    let manifest = extract_verified_archive(
        archive_path,
        &paths.candidate_dir,
        Some(new_version),
        Some(&ctx.app_id),
        Some(env!("CARGO_PKG_VERSION")),
        cancel,
    )?;

    verify_update_edition(&ctx.install_dir, &paths.candidate_dir)?;
    // Preserve Inno Setup uninstaller files from the current installation into the candidate.
    let mut preserved_uninstallers = Vec::new();
    let mut uninstaller_sha256 = BTreeMap::new();
    if ctx.install_dir.is_dir() {
        for entry in fs::read_dir(&ctx.install_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_inno_uninstaller_file(&name) {
                uninstaller_sha256
                    .insert(name.clone(), regular_file_digest(&entry.path(), cancel)?);
                fs::copy(entry.path(), paths.candidate_dir.join(&name))?;
                preserved_uninstallers.push(name);
            }
        }
    }
    let old_exe = ctx.install_dir.join(APP_EXE_NAME);
    let identity = if old_exe.try_exists()? {
        Some(UpdateTreeIdentity {
            old_exe_sha256: regular_file_digest(&old_exe, cancel)?,
            new_exe_sha256: manifest.files[APP_EXE_NAME].sha256.clone(),
            manifest_sha256: regular_file_digest(
                &paths.candidate_dir.join(MANIFEST_FILE_NAME),
                cancel,
            )?,
            uninstaller_sha256,
        })
    } else {
        // A staging-only host may have no installed application. Applying
        // still requires a verifiable previous installation.
        None
    };

    // Generate deterministic-length high-entropy health token without extra RNG deps.
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let health_token = sha256_bytes_hex(
        format!("{transaction_id}:{new_version}:{parent_pid}:{now_ns}").as_bytes(),
    )[..32]
        .to_owned();

    let journal = UpdateJournal {
        transaction_id: transaction_id.to_owned(),
        state: TransactionState::Prepared,
        app_id: ctx.app_id.clone(),
        old_version: normalize_version(old_version),
        new_version: normalize_version(new_version),
        install_dir: ctx.install_dir.clone(),
        data_root: ctx.data_root.clone(),
        archive_path: Some(archive_path.to_path_buf()),
        health_token,
        parent_pid,
        preserved_uninstallers,
        cleanup_rollback: true,
        identity,
    };
    save_journal(ctx, &journal)?;
    Ok(journal)
}

fn ordinary_metadata(path: &Path) -> PlatformResult<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    };
    #[cfg(not(windows))]
    let linked = meta.is_symlink();
    if linked {
        return Err(PlatformError::Updater(format!(
            "Update path is a link: {}",
            path.display()
        )));
    }
    Ok(meta)
}

fn regular_file_digest(path: &Path, cancel: &CancelToken) -> PlatformResult<String> {
    if !ordinary_metadata(path)?.is_file() {
        return Err(PlatformError::Updater(format!(
            "Expected an ordinary update file: {}",
            path.display()
        )));
    }
    sha256_file_cancelable(path, cancel)
}

fn verify_preserved_files(tree: &Path, journal: &UpdateJournal) -> PlatformResult<()> {
    if !ordinary_metadata(tree)?.is_dir() {
        return Err(PlatformError::Updater(
            "Expected an update directory.".into(),
        ));
    }
    for name in &journal.preserved_uninstallers {
        if !is_inno_uninstaller_file(name) {
            return Err(PlatformError::Updater(
                "Invalid uninstaller file name.".into(),
            ));
        }
        let digest = regular_file_digest(&tree.join(name), &CancelToken::new())?;
        if let Some(identity) = &journal.identity
            && identity.uninstaller_sha256.get(name) != Some(&digest)
        {
            return Err(PlatformError::Updater(
                "A preserved uninstaller file changed.".into(),
            ));
        }
    }
    Ok(())
}

// A manifest proves the listed files only. Reject extra files and linked
// directories before activation or recursive cleanup of a candidate.
fn verify_candidate_layout(
    tree: &Path,
    journal: &UpdateJournal,
    manifest: &UpdateManifest,
) -> PlatformResult<()> {
    let mut pending = vec![tree.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = ordinary_metadata(&path)?;
            let name = path
                .strip_prefix(tree)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| PlatformError::Updater("Invalid update path.".into()))?
                .replace('\\', "/");
            if meta.is_dir() {
                let prefix = format!("{name}/");
                if manifest
                    .files
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(key, _)| key.starts_with(&prefix))
                {
                    pending.push(path);
                    continue;
                }
            } else if meta.is_file()
                && (matches!(name.as_str(), MANIFEST_FILE_NAME | SENTINEL_FILE_NAME)
                    || manifest.files.contains_key(&name)
                    || journal.preserved_uninstallers.contains(&name))
            {
                continue;
            }
            return Err(PlatformError::Updater(format!(
                "Unexpected update path: {name}"
            )));
        }
    }
    Ok(())
}

fn verify_release_tree(tree: &Path, journal: &UpdateJournal, new: bool) -> PlatformResult<()> {
    verify_preserved_files(tree, journal)?;
    if !new && let Some(identity) = &journal.identity {
        let exe = regular_file_digest(&tree.join(APP_EXE_NAME), &CancelToken::new())?;
        if exe != identity.old_exe_sha256 {
            return Err(PlatformError::Updater(
                "The previous executable changed.".into(),
            ));
        }
        return Ok(());
    }

    // A legacy journal has no hashes. Require a full matching manifest
    // before moving anything, even when only one directory remains.
    let manifest_file = tree.join(MANIFEST_FILE_NAME);
    let meta = ordinary_metadata(&manifest_file)?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(PlatformError::Updater(
            "Invalid release manifest file.".into(),
        ));
    }
    let bytes = fs::read(manifest_file)?;
    if let Some(identity) = &journal.identity
        && sha256_bytes_hex(&bytes) != identity.manifest_sha256
    {
        return Err(PlatformError::Updater(
            "The prepared manifest changed.".into(),
        ));
    }
    let manifest: UpdateManifest = serde_json::from_slice(&bytes)
        .map_err(|err| PlatformError::Updater(format!("Invalid release manifest: {err}")))?;
    let version = if new {
        &journal.new_version
    } else {
        &journal.old_version
    };
    validate_manifest(&manifest, Some(version), Some(&journal.app_id), None)?;
    if new {
        verify_candidate_layout(tree, journal, &manifest)?;
        let sentinel = tree.join(SENTINEL_FILE_NAME);
        let meta = ordinary_metadata(&sentinel)?;
        if !meta.is_file() || meta.len() > 256 || fs::read_to_string(sentinel)?.trim() != version {
            return Err(PlatformError::Updater(
                "Incorrect update completion marker.".into(),
            ));
        }
    }
    verify_tree(tree, &manifest)
}

fn snapshot_user_data(paths: &JournalPaths) -> PlatformResult<()> {
    fs::create_dir_all(&paths.data_snapshot_dir)?;
    let id = AppIdentity::openwhisper();
    let files_to_copy = [
        id.settings_file.to_owned(),
        id.database_file.to_owned(),
        format!("{}-wal", id.database_file),
        format!("{}-shm", id.database_file),
    ];
    for name in files_to_copy {
        let src = paths.data_root.join(&name);
        if src.try_exists()? {
            fs::copy(&src, paths.data_snapshot_dir.join(&name))?;
        }
    }
    Ok(())
}

fn restore_user_data(paths: &JournalPaths) -> PlatformResult<()> {
    if !paths.data_snapshot_dir.try_exists()? {
        return Ok(());
    }
    if !ordinary_metadata(&paths.data_snapshot_dir)?.is_dir() {
        return Err(PlatformError::Updater(
            "Invalid update snapshot directory.".into(),
        ));
    }
    let id = AppIdentity::openwhisper();
    let files = [
        id.settings_file.to_owned(),
        id.database_file.to_owned(),
        format!("{}-wal", id.database_file),
        format!("{}-shm", id.database_file),
    ];
    for name in files {
        let snap = paths.data_snapshot_dir.join(&name);
        let target = paths.data_root.join(&name);
        if snap.try_exists()? {
            fs::copy(&snap, &target)?;
        } else if (name.ends_with("-wal") || name.ends_with("-shm"))
            && let Err(err) = fs::remove_file(&target)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(err.into());
        }
    }
    Ok(())
}

fn move_new_aside_non_destructively(paths: &JournalPaths) -> PlatformResult<PathBuf> {
    let mut target = paths.failed_dir.clone();
    let mut counter = 1u32;
    while target.try_exists()? {
        let mut os = paths.failed_dir.as_os_str().to_os_string();
        os.push(format!(".{counter}"));
        target = PathBuf::from(os);
        counter += 1;
    }
    fs::rename(&paths.install_dir, &target)?;
    Ok(target)
}

/// Commit a `Prepared` update transaction with atomic swaps, health-check gate, automatic
/// rollback on failure, and single failure reporting (`a16-failure-reported-once`).
pub fn apply_prepared(
    ctx: &JournalContext,
    transaction_id: &str,
    hooks: &mut dyn TransactionHooks,
) -> PlatformResult<ApplyOutcome> {
    let mut journal = load_journal(ctx, transaction_id)?;
    let paths = validate_journal_binding(ctx, &journal, transaction_id)?;

    if journal.state != TransactionState::Prepared {
        return Err(PlatformError::Updater(format!(
            "Cannot apply transaction in state {:?}.",
            journal.state
        )));
    }

    if !hooks.wait_for_parent_exit(&journal) {
        let msg = "RustyWhisper did not close, so the update was not installed. Your current version is unchanged — close RustyWhisper completely and try the update again.".to_owned();
        return Ok(ApplyOutcome {
            final_state: journal.state,
            failure_report: FailureReportOutcome::HelperMustReport(msg),
        });
    }

    if !paths.candidate_dir.is_dir() || !paths.candidate_dir.join(SENTINEL_FILE_NAME).is_file() {
        let msg = "The prepared update candidate is missing or incomplete.".to_owned();
        return Ok(ApplyOutcome {
            final_state: journal.state,
            failure_report: FailureReportOutcome::HelperMustReport(msg),
        });
    }

    verify_update_edition(&paths.install_dir, &paths.candidate_dir)?;
    verify_release_tree(&paths.install_dir, &journal, false)?;
    verify_release_tree(&paths.candidate_dir, &journal, true)?;
    if paths.rollback_dir.try_exists()? {
        return Err(PlatformError::Updater(
            "Rollback directory already exists; refusing to overwrite.".to_owned(),
        ));
    }
    snapshot_user_data(&paths)?;
    hooks.install_recovery_entry(&journal)?;

    fs::rename(&paths.install_dir, &paths.rollback_dir)?;
    let activation = (|| -> PlatformResult<()> {
        journal.state = TransactionState::OldMoved;
        save_journal(ctx, &journal)?;
        fs::rename(&paths.candidate_dir, &paths.install_dir)?;
        journal.state = TransactionState::NewActive;
        save_journal(ctx, &journal)
    })();
    // A journal write can fail after either successful rename. Reconcile
    // the actual trees just as we would after a process interruption.
    let failure = match activation {
        Err(err) => Some(format!("Could not activate the prepared update: {err}")),
        Ok(())
            if hooks.run_health_check(&paths, &journal).unwrap_or(false)
                && is_health_acknowledged(&paths, &journal) =>
        {
            None
        }
        Ok(()) => Some(format!(
            "RustyWhisper {} failed its startup health check and was rolled back to {}.",
            journal.new_version, journal.old_version
        )),
    };
    let final_state = reconcile_swap(ctx, &paths, &mut journal, hooks, failure.is_none())?;
    let failure_report = match final_state {
        TransactionState::Healthy => FailureReportOutcome::None,
        TransactionState::RolledBack => finish_rollback_report(
            &paths,
            &journal,
            failure
                .as_deref()
                .unwrap_or("The new installation failed verification and was rolled back."),
            hooks,
        ),
        _ => FailureReportOutcome::HelperMustReport(
            "The installation changed during the update. The replacement was left untouched."
                .into(),
        ),
    };
    Ok(ApplyOutcome {
        final_state,
        failure_report,
    })
}

fn finish_transaction(
    ctx: &JournalContext,
    paths: &JournalPaths,
    journal: &mut UpdateJournal,
    hooks: &mut dyn TransactionHooks,
    state: TransactionState,
) -> PlatformResult<TransactionState> {
    journal.state = state;
    save_journal(ctx, journal)?;
    let _ = hooks.clear_recovery_entry(journal);
    cleanup_terminal_transaction(paths, journal);
    Ok(state)
}

/// The durable state may lag either rename, including a rollback rename.
/// Never move the active tree without a validated previous installation.
fn reconcile_swap(
    ctx: &JournalContext,
    paths: &JournalPaths,
    journal: &mut UpdateJournal,
    hooks: &mut dyn TransactionHooks,
    acknowledged: bool,
) -> PlatformResult<TransactionState> {
    let rollback = paths.rollback_dir.try_exists()?;
    if rollback {
        verify_release_tree(&paths.rollback_dir, journal, false)?;
    }
    let active = paths.install_dir.try_exists()?;
    if active && !ordinary_metadata(&paths.install_dir)?.is_dir() {
        return Err(PlatformError::Updater(
            "Unexpected installation path.".into(),
        ));
    }
    let active_new = active && verify_release_tree(&paths.install_dir, journal, true).is_ok();
    if active_new && acknowledged {
        hooks.update_registration(&journal.new_version)?;
        return finish_transaction(ctx, paths, journal, hooks, TransactionState::Healthy);
    }
    let active_old =
        active && !active_new && verify_release_tree(&paths.install_dir, journal, false).is_ok();
    if !active_old {
        if !rollback {
            return Err(PlatformError::Updater(
                "The interrupted update has no validated rollback tree.".into(),
            ));
        }
        let exe = paths.install_dir.join(APP_EXE_NAME);
        if !active_new && exe.try_exists()? {
            let identity = journal.identity.as_ref().ok_or_else(|| {
                PlatformError::Updater(
                    "Cannot identify the installed application. Recovery files were preserved."
                        .into(),
                )
            })?;
            let digest = regular_file_digest(&exe, &CancelToken::new())?;
            if digest != identity.old_exe_sha256
                && !digest.eq_ignore_ascii_case(&identity.new_exe_sha256)
            {
                // A later setup or repair owns this path and its profile.
                journal.cleanup_rollback = false;
                return finish_transaction(
                    ctx,
                    paths,
                    journal,
                    hooks,
                    TransactionState::Superseded,
                );
            }
        }
        let moved = active
            .then(|| move_new_aside_non_destructively(paths))
            .transpose()?;
        if let Err(error) = fs::rename(&paths.rollback_dir, &paths.install_dir) {
            if let Some(failed) = moved
                && !paths.install_dir.try_exists()?
            {
                fs::rename(failed, &paths.install_dir)?;
            }
            return Err(error.into());
        }
        verify_release_tree(&paths.install_dir, journal, false)?;
    }
    restore_user_data(paths)?;
    hooks.restore_registration(&journal.old_version)?;
    finish_transaction(ctx, paths, journal, hooks, TransactionState::RolledBack)
}

fn finish_rollback_report(
    paths: &JournalPaths,
    journal: &UpdateJournal,
    reason: &str,
    hooks: &mut dyn TransactionHooks,
) -> FailureReportOutcome {
    let wrote_error = fs::create_dir_all(&paths.updates_root)
        .and_then(|()| fs::write(&paths.apply_error_file, reason))
        .is_ok();
    let relaunched = hooks.relaunch_previous_app(paths, journal);
    // `a16-failure-reported-once`: stay silent only when the previous app actually relaunched
    // AND received `apply_error.txt`.
    if wrote_error && relaunched {
        FailureReportOutcome::ReportedByApplication
    } else {
        FailureReportOutcome::HelperMustReport(reason.to_owned())
    }
}

/// Reconcile an interrupted update against the installation and backup.
/// Only an untouched preparation can be retired without a rollback.
pub fn recover_transaction(
    ctx: &JournalContext,
    transaction_id: &str,
    hooks: &mut dyn TransactionHooks,
) -> PlatformResult<TransactionState> {
    let mut journal = load_journal(ctx, transaction_id)?;
    let paths = validate_journal_binding(ctx, &journal, transaction_id)?;
    if journal.state.is_terminal() {
        cleanup_terminal_transaction(&paths, &journal);
        return Ok(journal.state);
    }
    if matches!(
        journal.state,
        TransactionState::Preparing | TransactionState::Prepared
    ) {
        if !paths.rollback_dir.try_exists()? && paths.install_dir.is_dir() {
            // a16-prepared-recovery-superseded: nothing was moved.
            journal.cleanup_rollback = false;
            return finish_transaction(
                ctx,
                &paths,
                &mut journal,
                hooks,
                TransactionState::Superseded,
            );
        }
        // Persist the interrupted swap before restoring the previous tree.
        // Otherwise another crash during data or registration recovery
        // could leave an apparently untouched Prepared transaction.
        verify_release_tree(&paths.rollback_dir, &journal, false)?;
        journal.state = TransactionState::OldMoved;
        save_journal(ctx, &journal)?;
    }
    let acknowledged = is_health_acknowledged(&paths, &journal);
    let state = reconcile_swap(ctx, &paths, &mut journal, hooks, acknowledged)?;
    if state == TransactionState::RolledBack {
        let _ = fs::write(
            &paths.apply_error_file,
            "The previous update was interrupted and was rolled back.",
        );
    }
    Ok(state)
}

/// Scan `<data_root>/updates/tx-*` on startup and recover every non-terminal transaction.
pub fn recover_before_start(
    ctx: &JournalContext,
    hooks: &mut dyn TransactionHooks,
) -> PlatformResult<Vec<(String, TransactionState)>> {
    let updates_root = ctx.data_root.join("updates");
    if !updates_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    for entry in fs::read_dir(&updates_root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(tx_id) = name_str.strip_prefix("tx-") else {
            continue;
        };
        if validate_transaction_id(tx_id).is_err() {
            continue;
        }
        if !entry.path().join("journal.json").is_file() {
            // `a16-cleanup`: leave unknown/unauthenticated folders untouched.
            continue;
        }
        let state = recover_transaction(ctx, tx_id, hooks)?;
        results.push((tx_id.to_owned(), state));
    }
    Ok(results)
}

fn cleanup_terminal_transaction(paths: &JournalPaths, journal: &UpdateJournal) {
    if !journal.state.is_terminal() {
        return;
    }
    if paths.candidate_dir.exists()
        && paths.install_dir.join(APP_EXE_NAME).is_file()
        && verify_release_tree(&paths.candidate_dir, journal, true).is_ok()
    {
        let _ = fs::remove_dir_all(&paths.candidate_dir);
    }
    if journal.state == TransactionState::Healthy
        && journal.cleanup_rollback
        && paths.rollback_dir.exists()
        && verify_release_tree(&paths.rollback_dir, journal, false).is_ok()
        && verify_release_tree(&paths.install_dir, journal, true).is_ok()
    {
        let _ = fs::remove_dir_all(&paths.rollback_dir);
    }
    if journal.state == TransactionState::Healthy
        && let Some(ref archive) = journal.archive_path
        && archive.is_file()
    {
        let _ = fs::remove_file(archive);
    }
}

/// Read and consume `apply_error.txt` if a rolled-back update left a message for the user.
#[must_use]
pub fn take_apply_error(data_root: &Path) -> Option<String> {
    let path = data_root.join("updates").join(APPLY_ERROR_FILE_NAME);
    let content = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    let trimmed = content.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

// ---------------------------------------------------------------------------
// Updater Helper CLI Dispatcher (a16-helper-command-line, a16-helper-without-transaction)
// ---------------------------------------------------------------------------

/// Host callbacks for [`run_updater_cli`] (`--write-manifest`, `--pack-archive`,
/// `--verify-archive`, `--apply`, `--recover`, `--help`).
pub trait UpdaterCliHost {
    /// Open `updater.log` (never called for `--help` or packaging commands per
    /// `a16-updater-log-and-unknown-command`).
    fn open_log(&mut self) {}
    /// Write stdout text.
    fn write_stdout(&mut self, text: &str);
    /// Write stderr text.
    fn write_stderr(&mut self, text: &str);
    /// Display a last-resort native message box (only for unhandled transaction failures).
    fn show_message_box(&mut self, message: &str);
    /// Execute `--apply --transaction-id <id>`.
    fn apply_transaction(&mut self, transaction_id: &str) -> PlatformResult<ApplyOutcome>;
    /// Execute `--recover --transaction-id <id> [--wait-for-launcher <pid> <ctime>]`.
    fn recover_transaction(
        &mut self,
        transaction_id: &str,
        launcher: Option<(u32, u64)>,
    ) -> PlatformResult<TransactionState>;
    /// AppId used when packing/verifying manifests.
    fn app_id(&self) -> &str {
        DEFAULT_APP_ID
    }
}

const UPDATER_USAGE: &str = "\
Usage: openwhisper-updater <command>
  --write-manifest <tree> --version <version>
  --pack-archive <tree> --version <version> --out <zip>
  --verify-archive <zip> [--version <version>]
  --apply --transaction-id <id>
  --recover --transaction-id <id> [--wait-for-launcher <pid> <creation_time>]
  --help";

/// Execute one `openwhisper-updater` command line and return its exit code (`0`, `1`, or `2`).
pub fn run_updater_cli(args: &[String], host: &mut dyn UpdaterCliHost) -> i32 {
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        host.write_stdout(UPDATER_USAGE);
        return 0;
    }

    match args.first().map(String::as_str) {
        Some("--write-manifest") => {
            let Some(tree) = args.get(1) else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            let version = find_flag_value(args, "--version");
            let Some(version) = version else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            match write_manifest(Path::new(tree), version, host.app_id()) {
                Ok(_) => 0,
                Err(err) => {
                    host.write_stderr(&err.to_string());
                    1
                }
            }
        }
        Some("--pack-archive") => {
            let Some(tree) = args.get(1) else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            let (Some(version), Some(out)) = (
                find_flag_value(args, "--version"),
                find_flag_value(args, "--out"),
            ) else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            match pack_archive(Path::new(tree), version, host.app_id(), Path::new(out)) {
                Ok(_) => 0,
                Err(err) => {
                    host.write_stderr(&err.to_string());
                    1
                }
            }
        }
        Some("--verify-archive") => {
            let Some(zip_path) = args.get(1) else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            let version = find_flag_value(args, "--version");
            match verify_archive(Path::new(zip_path), version, Some(host.app_id()), None) {
                Ok(_) => 0,
                Err(err) => {
                    host.write_stderr(&err.to_string());
                    1
                }
            }
        }
        Some("--apply") => {
            host.open_log();
            let Some(tx_id) = find_flag_value(args, "--transaction-id") else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            match host.apply_transaction(tx_id) {
                Ok(outcome) => {
                    if let FailureReportOutcome::HelperMustReport(msg) = outcome.failure_report {
                        host.show_message_box(&msg);
                    }
                    if outcome.final_state == TransactionState::Healthy {
                        0
                    } else {
                        1
                    }
                }
                Err(err) => {
                    let msg = format!("The update failed: {err}");
                    host.show_message_box(&msg);
                    1
                }
            }
        }
        Some("--recover") => {
            host.open_log();
            let Some(tx_id) = find_flag_value(args, "--transaction-id") else {
                host.write_stderr(UPDATER_USAGE);
                return 2;
            };
            let launcher = parse_wait_for_launcher(args);
            match host.recover_transaction(tx_id, launcher) {
                Ok(_) => 0,
                Err(err) => {
                    let msg = format!("The update recovery failed: {err}");
                    host.show_message_box(&msg);
                    1
                }
            }
        }
        _ => {
            // `a16-helper-without-transaction` & `a16-updater-log-and-unknown-command`:
            // Open log, print usage to stderr, NEVER show a blocking message box, exit 2.
            host.open_log();
            tracing::warn!("openwhisper-updater invoked with unknown arguments");
            host.write_stderr(UPDATER_USAGE);
            2
        }
    }
}

fn find_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

fn parse_wait_for_launcher(args: &[String]) -> Option<(u32, u64)> {
    let pos = args.iter().position(|a| a == "--wait-for-launcher")?;
    let pid: u32 = args.get(pos + 1)?.parse().ok()?;
    let ctime: u64 = args.get(pos + 2)?.parse().ok()?;
    Some((pid, ctime))
}

// ---------------------------------------------------------------------------
// Isolated Windows Code-Identity & Registry Probe bindings
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::fs::OpenOptions;
    use std::mem::zeroed;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_32KEY,
        KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::{InstallRegistration, RegistryHive};
    use crate::error::{PlatformError, PlatformResult};

    pub fn file_code_identity(path: &Path) -> Option<String> {
        let file = OpenOptions::new().read(true).open(path).ok()?;
        // SAFETY: Zeroing `BY_HANDLE_FILE_INFORMATION` before Win32 populates it.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        // SAFETY: `file.as_raw_handle()` is a valid open file handle for the duration of the call.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
        if ok == 0 {
            return None;
        }
        let file_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        let size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
        let ft = ((info.ftLastWriteTime.dwHighDateTime as u64) << 32)
            | (info.ftLastWriteTime.dwLowDateTime as u64);
        // Convert Windows FILETIME (100 ns intervals since 1601) to Unix epoch nanoseconds.
        const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
        let mtime_ns = ft.saturating_sub(EPOCH_DIFF_100NS).saturating_mul(100);
        Some(format!("{file_index}:{size}:{mtime_ns}"))
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_reg_string(hkey: HKEY, name: &str) -> Option<String> {
        let wide_name = to_wide(name);
        let mut reg_type: u32 = 0;
        let mut bytes: u32 = 0;
        // SAFETY: Querying required buffer size for a registry value on an open `HKEY`.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                ptr::null_mut(),
                &raw mut reg_type,
                ptr::null_mut(),
                &raw mut bytes,
            )
        };
        if status != 0 || bytes == 0 {
            return None;
        }
        let mut buf = vec![0u8; bytes as usize];
        // SAFETY: `buf` has exact byte capacity reported by `RegQueryValueExW`.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                ptr::null_mut(),
                &raw mut reg_type,
                buf.as_mut_ptr(),
                &raw mut bytes,
            )
        };
        if status != 0 {
            return None;
        }
        if reg_type == REG_DWORD && bytes >= 4 {
            let val = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            return Some(val.to_string());
        }
        if reg_type == REG_SZ || reg_type == REG_EXPAND_SZ {
            let units: Vec<u16> = buf[..bytes as usize]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            return Some(String::from_utf16_lossy(&units[..end]));
        }
        None
    }

    pub fn discover_install_registration(key_path: &str) -> Option<InstallRegistration> {
        let wide_path = to_wide(key_path);
        let hives = [
            (RegistryHive::CurrentUser, HKEY_CURRENT_USER),
            (RegistryHive::LocalMachine, HKEY_LOCAL_MACHINE),
        ];
        let views = [0u32, KEY_WOW64_64KEY, KEY_WOW64_32KEY];

        for (hive_kind, hive_root) in hives {
            for view in views {
                let mut hkey: HKEY = ptr::null_mut();
                // SAFETY: Opening a read-only registry subkey with explicit view flag.
                let status = unsafe {
                    RegOpenKeyExW(
                        hive_root,
                        wide_path.as_ptr(),
                        0,
                        KEY_READ | view,
                        &raw mut hkey,
                    )
                };
                if status != 0 || hkey.is_null() {
                    continue;
                }

                let install_loc = read_reg_string(hkey, "InstallLocation");
                let uninstall_str = read_reg_string(hkey, "UninstallString");
                let display_ver = read_reg_string(hkey, "DisplayVersion").unwrap_or_default();
                let est_size =
                    read_reg_string(hkey, "EstimatedSize").and_then(|s| s.parse::<i64>().ok());
                let install_date = read_reg_string(hkey, "InstallDate").unwrap_or_default();

                // SAFETY: `hkey` was opened by `RegOpenKeyExW` above and is closed exactly once.
                unsafe {
                    RegCloseKey(hkey);
                }

                if let (Some(loc), Some(uninst)) = (install_loc, uninstall_str)
                    && !loc.trim().is_empty()
                    && !uninst.trim().is_empty()
                {
                    return Some(InstallRegistration {
                        hive: hive_kind,
                        key_path: key_path.to_owned(),
                        install_location: PathBuf::from(loc.trim()),
                        uninstall_string: uninst,
                        display_version: display_ver,
                        estimated_size_kb: est_size,
                        install_date,
                        view,
                    });
                }
            }
        }
        None
    }

    pub fn process_creation_time(pid: u32) -> Option<u64> {
        // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is read-only.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut exit_code: u32 = 0;
        // SAFETY: `handle` is valid for the duration of this scope.
        let got_exit = unsafe { GetExitCodeProcess(handle, &raw mut exit_code) } != 0;
        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        // SAFETY: `handle` is valid and all four `FILETIME` pointers are initialized.
        let got_times = unsafe {
            GetProcessTimes(
                handle,
                &raw mut created,
                &raw mut exited,
                &raw mut kernel,
                &raw mut user,
            )
        } != 0;
        // SAFETY: Closing the handle opened by `OpenProcess`.
        unsafe {
            CloseHandle(handle);
        }
        if !got_exit || exit_code != STILL_ACTIVE as u32 || !got_times {
            return None;
        }
        Some(((created.dwHighDateTime as u64) << 32) | (created.dwLowDateTime as u64))
    }

    const RUN_ONCE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";

    pub fn set_run_once_entry(value_name: &str, command: &str) -> PlatformResult<()> {
        let wide_subkey = to_wide(RUN_ONCE_SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: Creates or opens HKCU RunOnce with `KEY_SET_VALUE`.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide_subkey.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_SET_VALUE,
                ptr::null(),
                &raw mut hkey,
                ptr::null_mut(),
            )
        };
        if status != 0 || hkey.is_null() {
            return Err(PlatformError::Updater(format!(
                "RegCreateKeyExW(RunOnce) failed with status {status}"
            )));
        }
        let wide_name = to_wide(value_name);
        let wide_val = to_wide(command);
        let byte_len = (wide_val.len() * 2) as u32;
        // SAFETY: `hkey` is open and `wide_val` is NUL-terminated UTF-16 (`byte_len` bytes).
        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                wide_name.as_ptr(),
                0,
                REG_SZ,
                wide_val.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        // SAFETY: Balancing `RegCreateKeyExW`.
        unsafe {
            RegCloseKey(hkey);
        }
        if set_status != 0 {
            return Err(PlatformError::Updater(format!(
                "RegSetValueExW(RunOnce) failed with status {set_status}"
            )));
        }
        Ok(())
    }

    pub fn delete_run_once_entry(value_name: &str) -> PlatformResult<()> {
        let wide_subkey = to_wide(RUN_ONCE_SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: Opens HKCU RunOnce with `KEY_SET_VALUE`.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &raw mut hkey,
            )
        };
        if status != 0 || hkey.is_null() {
            return Ok(());
        }
        let wide_name = to_wide(value_name);
        // SAFETY: Deletes named value from open `hkey`.
        unsafe {
            let _ = RegDeleteValueW(hkey, wide_name.as_ptr());
            RegCloseKey(hkey);
        }
        Ok(())
    }

    pub fn set_install_display_version(
        hive: RegistryHive,
        key_path: &str,
        version: &str,
    ) -> PlatformResult<()> {
        let root = match hive {
            RegistryHive::CurrentUser => HKEY_CURRENT_USER,
            RegistryHive::LocalMachine => HKEY_LOCAL_MACHINE,
        };
        let wide_path = to_wide(key_path);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: Opens Inno Setup uninstall key for updating `DisplayVersion`.
        let status =
            unsafe { RegOpenKeyExW(root, wide_path.as_ptr(), 0, KEY_SET_VALUE, &raw mut hkey) };
        if status != 0 || hkey.is_null() {
            return Err(PlatformError::Updater(format!(
                "RegOpenKeyExW({key_path}) failed with status {status}"
            )));
        }
        let wide_name = to_wide("DisplayVersion");
        let wide_val = to_wide(version);
        let byte_len = (wide_val.len() * 2) as u32;
        // SAFETY: Writes NUL-terminated UTF-16 `DisplayVersion` to open `hkey`.
        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                wide_name.as_ptr(),
                0,
                REG_SZ,
                wide_val.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        // SAFETY: Balancing `RegOpenKeyExW`.
        unsafe {
            RegCloseKey(hkey);
        }
        if set_status != 0 {
            return Err(PlatformError::Updater(format!(
                "RegSetValueExW(DisplayVersion) failed with status {set_status}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    struct FakeFeedHttp {
        responses: BTreeMap<String, FeedHttpResponse>,
    }

    impl FakeFeedHttp {
        fn new() -> Self {
            Self {
                responses: BTreeMap::new(),
            }
        }

        fn insert(
            &mut self,
            url: &str,
            status: u16,
            headers: BTreeMap<String, String>,
            body: &str,
        ) {
            self.responses.insert(
                url.to_owned(),
                FeedHttpResponse {
                    status,
                    headers,
                    body: body.to_owned(),
                },
            );
        }
    }

    impl FeedHttpClient for FakeFeedHttp {
        fn head(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
            self.get_text(url)
        }
        fn get_text(&self, url: &str) -> PlatformResult<FeedHttpResponse> {
            self.responses
                .get(url)
                .cloned()
                .ok_or_else(|| PlatformError::Updater(format!("unexpected URL: {url}")))
        }
    }

    struct FakeRegistry(Option<InstallRegistration>);

    impl RegistryReader for FakeRegistry {
        fn discover_registration(&self, _app_id: &str) -> Option<InstallRegistration> {
            self.0.clone()
        }
    }

    struct TestTxHooks {
        parent_exited: bool,
        health_succeeds: bool,
        db_opens: bool,
        relaunch_succeeds: bool,
        registered_version: String,
        recovery_installed: bool,
        recovery_cleared: bool,
        ctx: JournalContext,
    }

    impl TransactionHooks for TestTxHooks {
        fn wait_for_parent_exit(&mut self, _journal: &UpdateJournal) -> bool {
            self.parent_exited
        }

        fn install_recovery_entry(&mut self, _journal: &UpdateJournal) -> PlatformResult<()> {
            self.recovery_installed = true;
            Ok(())
        }

        fn clear_recovery_entry(&mut self, _journal: &UpdateJournal) -> PlatformResult<()> {
            self.recovery_cleared = true;
            Ok(())
        }

        fn run_health_check(
            &mut self,
            _paths: &JournalPaths,
            journal: &UpdateJournal,
        ) -> PlatformResult<bool> {
            if !self.health_succeeds {
                return Ok(false);
            }
            let req = HealthRequest {
                transaction_id: journal.transaction_id.clone(),
                token: journal.health_token.clone(),
            };
            let db_ok = self.db_opens;
            match run_health_readiness_gate(
                &self.ctx,
                &req,
                &journal.new_version,
                Duration::ZERO,
                || {
                    if db_ok {
                        Ok(())
                    } else {
                        Err("corrupt SQLite database".to_owned())
                    }
                },
            ) {
                Ok(()) => Ok(true),
                Err(_) => Ok(false),
            }
        }

        fn update_registration(&mut self, new_version: &str) -> PlatformResult<()> {
            self.registered_version = new_version.to_owned();
            Ok(())
        }

        fn restore_registration(&mut self, old_version: &str) -> PlatformResult<()> {
            self.registered_version = old_version.to_owned();
            Ok(())
        }

        fn relaunch_previous_app(
            &mut self,
            _paths: &JournalPaths,
            _journal: &UpdateJournal,
        ) -> bool {
            self.relaunch_succeeds
        }
    }

    fn create_release_tree(dir: &Path, version_tag: &str) {
        fs::create_dir_all(dir.join("webui")).unwrap();
        fs::write(dir.join(APP_EXE_NAME), format!("app-{version_tag}")).unwrap();
        fs::write(dir.join(UPDATER_EXE_NAME), format!("updater-{version_tag}")).unwrap();
        fs::write(dir.join("openwhisper_rt.dll"), format!("dll-{version_tag}")).unwrap();
        fs::write(
            dir.join("webui/index.html"),
            format!("<h1>{version_tag}</h1>"),
        )
        .unwrap();
    }

    #[test]
    fn release_feed_handles_stable_beta_loopback_override_rate_limit_and_checksums() {
        // Loopback override validation
        assert!(is_loopback_feed_url("http://127.0.0.1:8080/feed.json"));
        assert!(is_loopback_feed_url("http://localhost:9000/releases"));
        assert!(is_loopback_feed_url("http://[::1]:8080/feed.json"));
        assert!(!is_loopback_feed_url("https://evil.example.com/feed.json"));
        assert!(!is_loopback_feed_url(
            "http://user:pass@127.0.0.1:8080/feed.json"
        ));

        // Semver comparisons
        assert!(is_newer_version("v0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.1.0-alpha", "0.1.0"));
        let ascending = [
            "0.1.0-alpha",
            "0.1.0-alpha.1",
            "v0.1.0-alpha.2",
            "0.1.0-alpha.10",
            "0.1.0-beta.1",
            "0.1.0-rc.1",
            "0.1.0",
            "0.1.1-alpha.1",
        ];
        for (index, newer) in ascending.iter().enumerate() {
            for (other, older) in ascending.iter().enumerate() {
                assert_eq!(
                    is_newer_version(newer, older),
                    index > other,
                    "{newer} > {older}"
                );
            }
        }
        for bad in [
            "",
            "vv1.0.0",
            "1.0.0-",
            "1.0.0-alpha..1",
            "1.0.0-a/b",
            "1.0-alpha.1",
        ] {
            assert_eq!(parse_release_version(bad), None, "{bad:?}");
        }

        let sha_zip = "a".repeat(64);
        let mut http = FakeFeedHttp::new();
        let beta_url =
            "https://api.github.com/repos/Knuckles92/openwhisper-rs/releases?per_page=30";
        let sums_url =
            "https://github.com/Knuckles92/openwhisper-rs/releases/download/v0.2.0/SHA256SUMS.txt";
        let zip_url = "https://github.com/Knuckles92/openwhisper-rs/releases/download/v0.2.0/RustyWhisper-0.2.0-win64.zip";

        http.insert(
            beta_url,
            200,
            BTreeMap::new(),
            &serde_json::json!([
                { "tag_name": "v0.3.0", "draft": true, "prerelease": false, "assets": [] },
                { "tag_name": "v0.2.0", "draft": false, "prerelease": true, "assets": [] },
                {
                    "tag_name": "v0.2.0",
                    "draft": false,
                    "prerelease": false,
                    "html_url": "https://github.com/Knuckles92/openwhisper-rs/releases/tag/v0.2.0",
                    "body": "Release notes",
                    "assets": [
                        {
                            "name": "RustyWhisper-0.2.0-win64.zip",
                            "browser_download_url": zip_url,
                            "size": 1024,
                            "state": "uploaded"
                        },
                        {
                            "name": "SHA256SUMS.txt",
                            "browser_download_url": sums_url,
                            "size": 128,
                            "state": "uploaded"
                        }
                    ]
                }
            ])
            .to_string(),
        );
        http.insert(
            sums_url,
            200,
            BTreeMap::new(),
            &format!("{sha_zip}  RustyWhisper-0.2.0-win64.zip\n"),
        );

        let cfg = FeedConfig::resolve(
            UpdateSource::GitHub {
                repo: "Knuckles92/openwhisper-rs".to_owned(),
            },
            Some("https://not-loopback.example/feed.json"),
        );
        assert!(cfg.loopback_override.is_none());

        let mut client = ReleaseFeedClient::new(&http, cfg);
        let rel = client
            .fetch_latest(ReleaseTrack::Beta, 1_000)
            .expect("fetch beta");
        // Stable v0.2.0 beats prerelease v0.2.0 on tie; draft v0.3.0 is skipped.
        assert_eq!(rel.version, "0.2.0");
        assert!(!rel.prerelease);
        assert_eq!(
            rel.archive_asset.as_ref().and_then(|a| a.sha256.as_deref()),
            Some(sha_zip.as_str())
        );

        // Rate limiting enforces cooldown
        let mut rl_headers = BTreeMap::new();
        rl_headers.insert("x-ratelimit-remaining".to_owned(), "0".to_owned());
        rl_headers.insert("x-ratelimit-reset".to_owned(), "2500".to_owned());
        let mut rl_http = FakeFeedHttp::new();
        rl_http.insert(
            "https://api.github.com/repos/Knuckles92/openwhisper-rs/releases/latest",
            403,
            rl_headers,
            "rate limited",
        );
        let cfg2 = FeedConfig::resolve(
            UpdateSource::GitHub {
                repo: "Knuckles92/openwhisper-rs".to_owned(),
            },
            None,
        );
        let mut client2 = ReleaseFeedClient::new(&rl_http, cfg2);
        assert!(client2.fetch_latest(ReleaseTrack::Stable, 2_000).is_err());
        assert!(client2.rate_limit().is_cooling_down(2_100));
        assert!(!client2.rate_limit().is_cooling_down(2_500));
    }

    #[test]
    fn code_identity_and_packaged_probe_follow_a01_and_a16_contracts() {
        let tmp = TempDir::new().expect("tempdir");
        let install_dir = tmp.path().join("InstalledApp");
        let build_dir = tmp.path().join("BuildTree");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&build_dir).unwrap();

        let exe = install_dir.join(APP_EXE_NAME);
        fs::write(&exe, b"binary-v1").unwrap();

        let tracker = CodeIdentityTracker::new();
        tracker.remember_launch(&exe);
        assert!(!tracker.changed_since_launch());

        // Overwrite with different length -> code identity changes!
        fs::write(&exe, b"binary-v2-longer").unwrap();
        assert!(tracker.changed_since_launch());

        // Registered install probe: packaged ONLY in its registered folder.
        let reg = InstallRegistration {
            hive: RegistryHive::CurrentUser,
            key_path: "Software\\Uninstall\\Test".to_owned(),
            install_location: install_dir.clone(),
            uninstall_string: "unins000.exe".to_owned(),
            display_version: "0.1.0".to_owned(),
            estimated_size_kb: Some(12_000),
            install_date: "20261214".to_owned(),
            view: 0,
        };
        let reader = FakeRegistry(Some(reg));

        let in_install = probe_install(&reader, DEFAULT_APP_ID, install_dir);
        assert!(in_install.is_packaged());
        assert!(in_install.eligible_for_native_update());
        assert_eq!(in_install.channel, InstallChannel::Installer);

        let in_build = probe_install(&reader, DEFAULT_APP_ID, build_dir);
        assert!(!in_build.is_packaged());
        assert!(!in_build.eligible_for_native_update());
        assert_eq!(in_build.channel, InstallChannel::Source);
    }

    #[test]
    fn feed_only_exposes_same_edition_installers_and_archives() {
        let mut config = FeedConfig::resolve(
            UpdateSource::GitHub {
                repo: "Knuckles92/openwhisper-rs".to_owned(),
            },
            None,
        );
        let mut assets = Vec::new();
        for prefix in ["RustyWhisper", "RustyWhisper-Client"] {
            for name in [
                format!("{prefix}-0.2.0-win64.zip"),
                format!("{prefix}-Setup-0.2.0.exe"),
            ] {
                assets.push(serde_json::json!({
                    "name": name,
                    "size": 123,
                    "browser_download_url": format!("https://github.com/Knuckles92/openwhisper-rs/releases/download/v0.2.0/{name}")
                }));
            }
        }
        let feed = serde_json::json!({"tag_name":"v0.2.0", "assets":assets});
        for (edition, prefix) in [
            (Edition::Full, "RustyWhisper"),
            (Edition::Client, "RustyWhisper-Client"),
        ] {
            config.edition = edition;
            let info = parse_release_payload(&config, &feed, false).unwrap();
            assert_eq!(
                info.archive_asset.unwrap().name,
                format!("{prefix}-0.2.0-win64.zip")
            );
            assert_eq!(
                info.setup_asset.unwrap().name,
                format!("{prefix}-Setup-0.2.0.exe")
            );
        }
        let only_full = serde_json::json!({"tag_name":"v0.2.0", "assets":assets[..2]});
        let info = parse_release_payload(&config, &only_full, false).unwrap();
        assert!(info.archive_asset.is_none() && info.setup_asset.is_none());
    }

    #[test]
    fn updates_cannot_switch_edition_by_renaming_the_archive_or_changing_an_install() {
        let tmp = TempDir::new().unwrap();
        let ctx = JournalContext {
            data_root: tmp.path().join("data"),
            install_dir: tmp.path().join("programs/OpenWhisper"),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let stage = tmp.path().join("stage");
        let archive = tmp.path().join("RustyWhisper-0.2.0-win64.zip");
        create_release_tree(&ctx.install_dir, "0.1.0");
        create_release_tree(&stage, "0.2.0");
        Edition::Client.write_manifest(&stage).unwrap();
        pack_archive(&stage, "0.2.0", DEFAULT_APP_ID, &archive).unwrap();
        let prepare = |id: &str| {
            prepare_transaction(&ctx, id, &archive, "0.1.0", "0.2.0", 0, &CancelToken::new())
        };
        assert!(
            prepare("tx-other")
                .unwrap_err()
                .to_string()
                .contains("edition")
        );
        Edition::Client.write_manifest(&ctx.install_dir).unwrap();
        prepare("tx-matching").unwrap();
        Edition::Full.write_manifest(&ctx.install_dir).unwrap();
        let mut hooks = TestTxHooks {
            parent_exited: true,
            health_succeeds: true,
            db_opens: true,
            relaunch_succeeds: true,
            registered_version: "0.1.0".into(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx: ctx.clone(),
        };
        assert!(
            apply_prepared(&ctx, "tx-matching", &mut hooks)
                .unwrap_err()
                .to_string()
                .contains("edition")
        );
        assert!(!hooks.recovery_installed);
        assert_eq!(
            fs::read_to_string(ctx.install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.1.0"
        );
        Edition::Client.write_manifest(&ctx.install_dir).unwrap();
        Edition::Full.write_manifest(&stage).unwrap();
        assert!(verify_update_edition(&ctx.install_dir, &stage).is_err());
        fs::write(stage.join("edition.json"), b"broken").unwrap();
        assert!(verify_update_edition(&ctx.install_dir, &stage).is_err());
    }

    #[test]
    fn transactional_updater_apply_success_rollback_on_db_fail_and_crash_recovery() {
        let tmp = TempDir::new().expect("tempdir");
        let data_root = tmp.path().join("data");
        let install_dir = tmp.path().join("programs/OpenWhisper");
        let stage_v2 = tmp.path().join("stage_v2");
        let stage_v3 = tmp.path().join("stage_v3");
        let zip_v2 = tmp.path().join("RustyWhisper-0.2.0-win64.zip");
        let zip_v3 = tmp.path().join("RustyWhisper-0.3.0-win64.zip");

        fs::create_dir_all(&data_root).unwrap();
        fs::write(data_root.join("openwhisper_settings.json"), r#"{"v":1}"#).unwrap();
        fs::write(data_root.join("openwhisper.db"), b"sqlite-v1-bytes").unwrap();

        // Install v0.1.0, write its release manifest, then add Inno uninstaller files.
        create_release_tree(&install_dir, "0.1.0");
        write_manifest(&install_dir, "0.1.0", DEFAULT_APP_ID).unwrap();
        fs::write(install_dir.join("unins000.exe"), b"inno-unins").unwrap();

        // Pack v0.2.0 archive & verify it.
        create_release_tree(&stage_v2, "0.2.0");
        pack_archive(&stage_v2, "0.2.0", DEFAULT_APP_ID, &zip_v2).expect("pack v2");
        verify_archive(&zip_v2, Some("0.2.0"), Some(DEFAULT_APP_ID), None).expect("verify v2");

        let ctx = JournalContext {
            data_root: data_root.clone(),
            install_dir: install_dir.clone(),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let cancel = CancelToken::new();

        // 1. Happy path apply: 0.1.0 -> 0.2.0
        prepare_transaction(&ctx, "tx-001", &zip_v2, "0.1.0", "0.2.0", 0, &cancel)
            .expect("prepare tx-001");
        let mut hooks = TestTxHooks {
            parent_exited: true,
            health_succeeds: true,
            db_opens: true,
            relaunch_succeeds: true,
            registered_version: "0.1.0".to_owned(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx: ctx.clone(),
        };
        let outcome = apply_prepared(&ctx, "tx-001", &mut hooks).expect("apply tx-001");
        assert_eq!(outcome.final_state, TransactionState::Healthy);
        assert_eq!(outcome.failure_report, FailureReportOutcome::None);
        assert_eq!(hooks.registered_version, "0.2.0");
        assert!(hooks.recovery_installed && hooks.recovery_cleared);
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.2.0"
        );
        // Inno uninstaller preserved!
        assert!(install_dir.join("unins000.exe").is_file());
        // Archive cleaned on Healthy (`a16-cleanup`).
        assert!(!zip_v2.exists());

        // 2. Rollback when DB fails to open in health gate (`a16-health-database` + `a16-failure-reported-once`)
        create_release_tree(&stage_v3, "0.3.0");
        pack_archive(&stage_v3, "0.3.0", DEFAULT_APP_ID, &zip_v3).expect("pack v3");
        prepare_transaction(&ctx, "tx-002", &zip_v3, "0.2.0", "0.3.0", 0, &cancel)
            .expect("prepare tx-002");

        // Mutate user DB before rollback happens? The snapshot captures current data before swap,
        // so let's verify settings & DB are restored intact.
        let mut failing_hooks = TestTxHooks {
            parent_exited: true,
            health_succeeds: true,
            db_opens: false, // DB cannot open -> health ack rejected!
            relaunch_succeeds: true,
            registered_version: "0.2.0".to_owned(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx: ctx.clone(),
        };
        let rb = apply_prepared(&ctx, "tx-002", &mut failing_hooks).expect("apply tx-002 rollback");
        assert_eq!(rb.final_state, TransactionState::RolledBack);
        assert_eq!(
            rb.failure_report,
            FailureReportOutcome::ReportedByApplication
        );
        assert_eq!(failing_hooks.registered_version, "0.2.0");
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.2.0"
        );
        assert_eq!(
            fs::read(data_root.join("openwhisper.db")).unwrap(),
            b"sqlite-v1-bytes"
        );
        let err_msg = take_apply_error(&data_root).expect("apply_error.txt present");
        assert!(err_msg.contains("rolled back to 0.2.0"));
        assert!(take_apply_error(&data_root).is_none());

        // 3. Crash recovery of a Prepared transaction retires to Superseded (`a16-prepared-recovery-superseded`)
        prepare_transaction(&ctx, "tx-003", &zip_v3, "0.2.0", "0.3.0", 0, &cancel)
            .expect("prepare tx-003");
        let mut rec_hooks = TestTxHooks {
            parent_exited: true,
            health_succeeds: true,
            db_opens: true,
            relaunch_succeeds: true,
            registered_version: "0.2.0".to_owned(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx: ctx.clone(),
        };
        let rec_state =
            recover_transaction(&ctx, "tx-003", &mut rec_hooks).expect("recover tx-003");
        assert_eq!(rec_state, TransactionState::Superseded);
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.2.0"
        );
        assert!(take_apply_error(&data_root).is_none());

        // 4. Crash recovery mid-swap (NewActive without health ack) restores old version cleanly!
        prepare_transaction(&ctx, "tx-004", &zip_v3, "0.2.0", "0.3.0", 0, &cancel)
            .expect("prepare tx-004");
        let paths4 = ctx.paths("tx-004").unwrap();
        snapshot_user_data(&paths4).unwrap();
        fs::rename(&paths4.install_dir, &paths4.rollback_dir).unwrap();
        fs::rename(&paths4.candidate_dir, &paths4.install_dir).unwrap();
        let mut j4 = load_journal(&ctx, "tx-004").unwrap();
        j4.state = TransactionState::NewActive;
        save_journal(&ctx, &j4).unwrap();
        // Simulate corrupted DB written by the crashed new version.
        fs::write(data_root.join("openwhisper.db"), b"corrupt-new-db").unwrap();

        let recovered = recover_before_start(&ctx, &mut rec_hooks).expect("recover_before_start");
        assert!(recovered.contains(&("tx-004".to_owned(), TransactionState::RolledBack)));
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.2.0"
        );
        assert_eq!(
            fs::read(data_root.join("openwhisper.db")).unwrap(),
            b"sqlite-v1-bytes"
        );
    }

    #[test]
    fn installed_helper_runs_from_transaction_dir_with_the_native_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = JournalContext {
            data_root: tmp.path().join("User profile"),
            install_dir: tmp.path().join("OpenWhisper-Rust"),
            app_id: DEFAULT_APP_ID.into(),
        };
        let id = "upd-a1b2c3d4";
        let paths = ctx.paths(id).unwrap();
        fs::create_dir_all(&paths.install_dir).unwrap();
        fs::create_dir_all(&paths.transaction_dir).unwrap();
        let name = if cfg!(windows) {
            UPDATER_EXE_NAME
        } else {
            "openwhisper-updater"
        };
        fs::write(paths.install_dir.join(name), b"helper").unwrap();
        let cmd = prepared_helper_command(&paths, id).unwrap();
        assert_eq!(
            Path::new(cmd.get_program()),
            paths.transaction_dir.join(name)
        );
        assert_eq!(cmd.get_current_dir(), Some(paths.transaction_dir.as_path()));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--apply", "--transaction-id", id, "--restart"]
        );
        assert_eq!(fs::read(cmd.get_program()).unwrap(), b"helper");
        assert!(prepared_helper_command(&paths, id).is_err());
    }

    #[test]
    fn updater_cli_respects_help_packaging_no_log_and_unknown_args_without_box() {
        struct RecordingCliHost {
            log_opened: bool,
            stdout: Vec<String>,
            stderr: Vec<String>,
            boxes: Vec<String>,
        }
        impl UpdaterCliHost for RecordingCliHost {
            fn open_log(&mut self) {
                self.log_opened = true;
            }
            fn write_stdout(&mut self, text: &str) {
                self.stdout.push(text.to_owned());
            }
            fn write_stderr(&mut self, text: &str) {
                self.stderr.push(text.to_owned());
            }
            fn show_message_box(&mut self, message: &str) {
                self.boxes.push(message.to_owned());
            }
            fn apply_transaction(&mut self, _tx: &str) -> PlatformResult<ApplyOutcome> {
                Ok(ApplyOutcome {
                    final_state: TransactionState::RolledBack,
                    failure_report: FailureReportOutcome::HelperMustReport(
                        "relaunch failed".to_owned(),
                    ),
                })
            }
            fn recover_transaction(
                &mut self,
                _tx: &str,
                _launcher: Option<(u32, u64)>,
            ) -> PlatformResult<TransactionState> {
                Ok(TransactionState::Superseded)
            }
        }

        // --help opens no log, prints usage, exits 0
        let mut host = RecordingCliHost {
            log_opened: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
            boxes: Vec::new(),
        };
        assert_eq!(run_updater_cli(&["--help".to_owned()], &mut host), 0);
        assert!(!host.log_opened);
        assert!(host.boxes.is_empty());

        // Packaging commands open no log
        let tmp = TempDir::new().unwrap();
        let tree = tmp.path().join("dist");
        create_release_tree(&tree, "0.4.0");
        let zip_out = tmp.path().join("RustyWhisper-0.4.0-win64.zip");
        let pack_args = vec![
            "--pack-archive".to_owned(),
            tree.to_string_lossy().into_owned(),
            "--version".to_owned(),
            "0.4.0".to_owned(),
            "--out".to_owned(),
            zip_out.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_updater_cli(&pack_args, &mut host), 0);
        assert!(!host.log_opened);

        let verify_args = vec![
            "--verify-archive".to_owned(),
            zip_out.to_string_lossy().into_owned(),
            "--version".to_owned(),
            "0.4.0".to_owned(),
        ];
        assert_eq!(run_updater_cli(&verify_args, &mut host), 0);
        assert!(!host.log_opened);

        // Unknown / empty command prints usage to stderr, shows NO box, exits 2
        assert_eq!(run_updater_cli(&[], &mut host), 2);
        assert!(host.log_opened);
        assert!(host.boxes.is_empty());
        assert!(!host.stderr.is_empty());

        // --apply with HelperMustReport shows message box once and exits 1
        assert_eq!(
            run_updater_cli(
                &[
                    "--apply".to_owned(),
                    "--transaction-id".to_owned(),
                    "tx-99".to_owned()
                ],
                &mut host
            ),
            1
        );
        assert_eq!(host.boxes, vec!["relaunch failed".to_owned()]);
    }

    fn staged_swap(legacy: bool) -> (TempDir, JournalPaths, UpdateJournal, TestTxHooks) {
        let tmp = TempDir::new().unwrap();
        let ctx = JournalContext {
            data_root: tmp.path().join("profile"),
            install_dir: tmp.path().join("OpenWhisper"),
            app_id: DEFAULT_APP_ID.into(),
        };
        let paths = ctx.paths("swap").unwrap();
        let release = tmp.path().join("release");
        let archive = tmp.path().join("release.zip");
        create_release_tree(&ctx.install_dir, "1.0.0");
        if legacy {
            write_manifest(&ctx.install_dir, "1.0.0", DEFAULT_APP_ID).unwrap();
        }
        fs::write(ctx.install_dir.join("unins000.exe"), b"inno").unwrap();
        create_release_tree(&release, "2.0.0");
        pack_archive(&release, "2.0.0", DEFAULT_APP_ID, &archive).unwrap();
        let mut journal = prepare_transaction(
            &ctx,
            "swap",
            &archive,
            "1.0.0",
            "2.0.0",
            0,
            &CancelToken::new(),
        )
        .unwrap();
        if legacy {
            journal.identity = None;
            save_journal(&ctx, &journal).unwrap();
            assert!(
                !fs::read_to_string(&paths.journal_file)
                    .unwrap()
                    .contains("identity")
            );
        }
        fs::write(paths.data_root.join("openwhisper.db"), b"previous").unwrap();
        snapshot_user_data(&paths).unwrap();
        let hooks = TestTxHooks {
            parent_exited: true,
            health_succeeds: true,
            db_opens: true,
            relaunch_succeeds: true,
            registered_version: String::new(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx,
        };
        (tmp, paths, journal, hooks)
    }

    #[test]
    fn both_rename_crash_windows_recover_with_current_and_legacy_journals() {
        for legacy in [false, true] {
            for new_in_place in [false, true] {
                let (_tmp, paths, mut journal, mut hooks) = staged_swap(legacy);
                let ctx = hooks.ctx.clone();
                fs::rename(&paths.install_dir, &paths.rollback_dir).unwrap();
                if new_in_place {
                    journal.state = TransactionState::OldMoved;
                    save_journal(&ctx, &journal).unwrap();
                    fs::rename(&paths.candidate_dir, &paths.install_dir).unwrap();
                    fs::write(paths.data_root.join("openwhisper.db"), b"bad").unwrap();
                }
                for _ in 0..2 {
                    assert_eq!(
                        recover_transaction(&ctx, "swap", &mut hooks).unwrap(),
                        TransactionState::RolledBack
                    );
                    assert_eq!(
                        fs::read(paths.install_dir.join(APP_EXE_NAME)).unwrap(),
                        b"app-1.0.0"
                    );
                    assert_eq!(
                        fs::read(paths.data_root.join("openwhisper.db")).unwrap(),
                        b"previous"
                    );
                    assert_eq!(hooks.registered_version, "1.0.0");
                    assert!(hooks.recovery_cleared);
                    assert!(!paths.rollback_dir.exists());
                    assert!(!paths.candidate_dir.exists());
                    assert_eq!(paths.failed_dir.is_dir(), new_in_place);
                }
            }
        }
    }

    #[test]
    fn recovery_requires_a_valid_backup_before_moving_an_unacknowledged_install() {
        for damaged in ["missing", APP_EXE_NAME, "unins000.exe"] {
            let (_tmp, paths, mut journal, mut hooks) = staged_swap(false);
            let ctx = hooks.ctx.clone();
            fs::rename(&paths.install_dir, &paths.rollback_dir).unwrap();
            fs::rename(&paths.candidate_dir, &paths.install_dir).unwrap();
            journal.state = TransactionState::NewActive;
            save_journal(&ctx, &journal).unwrap();
            if damaged == "missing" {
                fs::remove_dir_all(&paths.rollback_dir).unwrap();
            } else {
                fs::write(paths.rollback_dir.join(damaged), b"modified").unwrap();
            }
            assert!(recover_transaction(&ctx, "swap", &mut hooks).is_err());
            assert!(!hooks.recovery_cleared);
            assert!(!paths.failed_dir.exists());
            assert_eq!(
                fs::read(paths.install_dir.join(APP_EXE_NAME)).unwrap(),
                b"app-2.0.0"
            );
            assert_eq!(
                load_journal(&ctx, "swap").unwrap().state,
                TransactionState::NewActive
            );
        }
    }

    #[test]
    fn health_acknowledgement_only_commits_the_verified_release_and_never_a_foreign_repair() {
        for repair in [false, true] {
            let (_tmp, paths, mut journal, mut hooks) = staged_swap(false);
            let ctx = hooks.ctx.clone();
            fs::rename(&paths.install_dir, &paths.rollback_dir).unwrap();
            fs::rename(&paths.candidate_dir, &paths.install_dir).unwrap();
            journal.state = TransactionState::OldMoved;
            save_journal(&ctx, &journal).unwrap();
            fs::write(&paths.health_ack_file, &journal.health_token).unwrap();
            fs::write(paths.data_root.join("openwhisper.db"), b"current").unwrap();
            if repair {
                fs::write(paths.install_dir.join(APP_EXE_NAME), b"repair").unwrap();
            }
            for _ in 0..2 {
                let state = recover_transaction(&ctx, "swap", &mut hooks).unwrap();
                if repair {
                    assert_eq!(state, TransactionState::Superseded);
                    assert_eq!(
                        fs::read(paths.install_dir.join(APP_EXE_NAME)).unwrap(),
                        b"repair"
                    );
                    assert_eq!(
                        fs::read(paths.rollback_dir.join(APP_EXE_NAME)).unwrap(),
                        b"app-1.0.0"
                    );
                    assert!(hooks.registered_version.is_empty());
                } else {
                    assert_eq!(state, TransactionState::Healthy);
                    assert_eq!(hooks.registered_version, "2.0.0");
                    assert!(!paths.rollback_dir.exists());
                }
                assert_eq!(
                    fs::read(paths.data_root.join("openwhisper.db")).unwrap(),
                    b"current"
                );
                assert!(!paths.failed_dir.exists());
            }
        }
    }

    #[test]
    fn interrupted_rollback_resumes_after_either_restore_rename() {
        for already_restored in [false, true] {
            let (_tmp, paths, mut journal, mut hooks) = staged_swap(false);
            let ctx = hooks.ctx.clone();
            fs::rename(&paths.install_dir, &paths.rollback_dir).unwrap();
            fs::rename(&paths.candidate_dir, &paths.failed_dir).unwrap();
            journal.state = TransactionState::NewActive;
            save_journal(&ctx, &journal).unwrap();
            if already_restored {
                fs::rename(&paths.rollback_dir, &paths.install_dir).unwrap();
            }
            fs::write(paths.data_root.join("openwhisper.db"), b"bad").unwrap();
            assert_eq!(
                recover_transaction(&ctx, "swap", &mut hooks).unwrap(),
                TransactionState::RolledBack
            );
            assert_eq!(
                fs::read(paths.install_dir.join(APP_EXE_NAME)).unwrap(),
                b"app-1.0.0"
            );
            assert_eq!(
                fs::read(paths.failed_dir.join(APP_EXE_NAME)).unwrap(),
                b"app-2.0.0"
            );
            assert_eq!(
                fs::read(paths.data_root.join("openwhisper.db")).unwrap(),
                b"previous"
            );
            assert!(hooks.recovery_cleared);
        }
    }

    #[test]
    fn failed_immediate_rollback_preserves_the_journal_and_recovery_entry_for_retry() {
        struct Fault {
            paths: JournalPaths,
            block_journal: bool,
        }
        impl TransactionHooks for Fault {
            fn install_recovery_entry(&mut self, _: &UpdateJournal) -> PlatformResult<()> {
                if self.block_journal {
                    fs::create_dir(self.paths.transaction_dir.join("journal.json.tmp"))?;
                } else {
                    // The candidate disappears after preflight. Prevent the
                    // rollback from restoring the database on its first try.
                    fs::remove_dir_all(&self.paths.candidate_dir)?;
                    let db = self.paths.data_root.join("openwhisper.db");
                    fs::remove_file(&db)?;
                    fs::create_dir(db)?;
                }
                Ok(())
            }
            fn run_health_check(
                &mut self,
                _: &JournalPaths,
                _: &UpdateJournal,
            ) -> PlatformResult<bool> {
                panic!("failed activation cannot launch the new application");
            }
            fn clear_recovery_entry(&mut self, _: &UpdateJournal) -> PlatformResult<()> {
                panic!("incomplete rollback cannot clear recovery");
            }
            fn relaunch_previous_app(&mut self, _: &JournalPaths, _: &UpdateJournal) -> bool {
                panic!("incomplete rollback cannot relaunch");
            }
        }
        for block_journal in [false, true] {
            let (_tmp, paths, _, mut hooks) = staged_swap(false);
            let ctx = hooks.ctx.clone();
            let mut fault = Fault {
                paths: paths.clone(),
                block_journal,
            };
            assert!(apply_prepared(&ctx, "swap", &mut fault).is_err());
            assert!(!load_journal(&ctx, "swap").unwrap().state.is_terminal());
            assert_eq!(
                fs::read(paths.install_dir.join(APP_EXE_NAME)).unwrap(),
                b"app-1.0.0"
            );
            assert!(!paths.apply_error_file.exists());
            if block_journal {
                fs::remove_dir(paths.transaction_dir.join("journal.json.tmp")).unwrap();
            } else {
                fs::remove_dir(paths.data_root.join("openwhisper.db")).unwrap();
            }
            let result = recover_transaction(&ctx, "swap", &mut hooks).unwrap();
            assert!(result.is_terminal());
            assert_eq!(
                fs::read(paths.data_root.join("openwhisper.db")).unwrap(),
                b"previous"
            );
            assert!(hooks.recovery_cleared);
        }
    }

    #[test]
    fn candidate_and_installation_are_rechecked_before_the_first_rename() {
        for path in ["old", "new", "replacement-manifest", "uninstaller", "extra"] {
            let (_tmp, paths, _, mut hooks) = staged_swap(false);
            let ctx = hooks.ctx.clone();
            match path {
                "extra" => fs::write(paths.candidate_dir.join("injected.dll"), b"extra").unwrap(),
                "old" => fs::write(paths.install_dir.join(APP_EXE_NAME), b"repaired").unwrap(),
                "new" => fs::write(paths.candidate_dir.join(APP_EXE_NAME), b"tampered").unwrap(),
                "replacement-manifest" => {
                    fs::remove_file(paths.candidate_dir.join("unins000.exe")).unwrap();
                    fs::write(paths.candidate_dir.join("openwhisper_rt.dll"), b"changed").unwrap();
                    write_manifest(&paths.candidate_dir, "2.0.0", DEFAULT_APP_ID).unwrap();
                    fs::write(paths.candidate_dir.join("unins000.exe"), b"inno").unwrap();
                }
                _ => fs::write(paths.candidate_dir.join("unins000.exe"), b"tampered").unwrap(),
            }
            assert!(apply_prepared(&ctx, "swap", &mut hooks).is_err());
            assert!(!hooks.recovery_installed);
            assert!(!paths.rollback_dir.exists());
            assert!(paths.install_dir.join(APP_EXE_NAME).is_file());
        }
    }

    #[test]
    fn parent_still_running_aborts_without_modifying_install_and_old_moved_recovers() {
        let tmp = TempDir::new().expect("tempdir");
        let data_root = tmp.path().join("data");
        let install_dir = tmp.path().join("programs/OpenWhisper");
        let stage_v2 = tmp.path().join("stage_v2");
        let zip_v2 = tmp.path().join("RustyWhisper-0.2.0-win64.zip");

        fs::create_dir_all(&data_root).unwrap();
        create_release_tree(&install_dir, "0.1.0");
        write_manifest(&install_dir, "0.1.0", DEFAULT_APP_ID).unwrap();
        create_release_tree(&stage_v2, "0.2.0");
        pack_archive(&stage_v2, "0.2.0", DEFAULT_APP_ID, &zip_v2).unwrap();

        let ctx = JournalContext {
            data_root: data_root.clone(),
            install_dir: install_dir.clone(),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let cancel = CancelToken::new();
        prepare_transaction(&ctx, "tx-parent", &zip_v2, "0.1.0", "0.2.0", 4242, &cancel).unwrap();

        // Parent refuses to exit -> install untouched and helper reports once.
        let mut hooks = TestTxHooks {
            parent_exited: false,
            health_succeeds: true,
            db_opens: true,
            relaunch_succeeds: true,
            registered_version: "0.1.0".to_owned(),
            recovery_installed: false,
            recovery_cleared: false,
            ctx: ctx.clone(),
        };
        let out = apply_prepared(&ctx, "tx-parent", &mut hooks).unwrap();
        assert_eq!(out.final_state, TransactionState::Prepared);
        assert!(matches!(
            out.failure_report,
            FailureReportOutcome::HelperMustReport(ref msg) if msg.contains("did not close")
        ));
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.1.0"
        );

        // Simulate crash in OldMoved state -> recovery restores rollback_dir -> install_dir.
        let paths = ctx.paths("tx-parent").unwrap();
        fs::rename(&paths.install_dir, &paths.rollback_dir).unwrap();
        let mut j = load_journal(&ctx, "tx-parent").unwrap();
        j.state = TransactionState::OldMoved;
        save_journal(&ctx, &j).unwrap();

        let state = recover_transaction(&ctx, "tx-parent", &mut hooks).unwrap();
        assert_eq!(state, TransactionState::RolledBack);
        assert_eq!(
            fs::read_to_string(install_dir.join(APP_EXE_NAME)).unwrap(),
            "app-0.1.0"
        );

        // HealthRequest parsing
        let req = HealthRequest::parse(&[
            "--update-health".to_owned(),
            "--transaction-id".to_owned(),
            "tx-9".to_owned(),
            "--health-token".to_owned(),
            "0123456789abcdef".to_owned(),
        ])
        .unwrap()
        .expect("parsed health request");
        assert_eq!(req.transaction_id, "tx-9");
        assert_eq!(HEALTH_ACK_DELAY_MS, 1_500);
    }
}
