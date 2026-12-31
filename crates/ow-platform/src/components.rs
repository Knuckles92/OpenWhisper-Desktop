//! Resumable SHA-256 verified component downloader, hard-link runtime/model adoption,
//! and restart-staged component updates/removals.
//!
//! Implements:
//! - `a03-quit-aborts-http`: cooperative cancellation stops downloads, extractions, and
//!   adoptions promptly and cleans up staging with zero half-adopted state.
//! - `a14-staged-component-change`: updating or removing a component that is currently
//!   loaded in-process (e.g. `NeMo-Speech.cpp`, which cannot be `FreeLibrary`'d safely)
//!   stages the change under `.pending/` and applies it on next startup via
//!   [`ComponentStore::settle_staged_changes`] and [`ComponentStore::prune_orphans`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_core::{StagedChange, catalog};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{PlatformError, PlatformResult};
use crate::process::CancelToken;

mod inventory;

/// Maximum unpacked bytes accepted from a component ZIP archive (4 GiB).
pub const MAX_COMPONENT_UNPACKED_BYTES: u64 = 4u64 << 30;
/// Maximum number of archive entries accepted from a component ZIP archive.
pub const MAX_COMPONENT_ARCHIVE_MEMBERS: usize = 50_000;
/// Default chunk size for cancelable file copies and SHA-256 hashing.
const IO_CHUNK_BYTES: usize = 64 * 1024;
/// Sentinel file written last to mark a component directory completely installed.
pub const INSTALLED_SENTINEL: &str = ".installed";
/// Manifest filename inside a component directory.
pub const COMPONENT_MANIFEST_FILE: &str = "manifest.json";
/// Installed metadata filename inside a speech-model directory.
pub const MODEL_INSTALLED_FILE: &str = "installed.json";

/// Compute lowercase 64-character hex SHA-256 of a byte slice.
#[must_use]
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    bytes_to_hex(&digest)
}

/// Compute lowercase 64-character hex SHA-256 of a file, checking `cancel` between chunks.
pub fn sha256_file_cancelable(path: &Path, cancel: &CancelToken) -> PlatformResult<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; IO_CHUNK_BYTES];
    loop {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "file verification canceled".to_owned(),
            ));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(bytes_to_hex(&hasher.finalize()))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

// ---------------------------------------------------------------------------
// Injectable HTTP Transfer for Resumable Verified Downloads
// ---------------------------------------------------------------------------

/// Streaming HTTP response returned by [`HttpTransfer::get_range`].
pub struct HttpRangeResponse {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub body: Box<dyn Read + Send>,
}

/// Injectable HTTP transport enabling deterministic download, resume, and cancel tests.
pub trait HttpTransfer: Send + Sync {
    /// Perform an HTTP GET request, optionally passing `Range: bytes=<offset>-`.
    fn get_range(&self, url: &str, range_start: Option<u64>) -> PlatformResult<HttpRangeResponse>;
}

/// Production [`HttpTransfer`] backed by `reqwest::blocking::Client`.
#[derive(Debug, Clone)]
pub struct ReqwestHttpTransfer {
    client: reqwest::blocking::Client,
}

impl ReqwestHttpTransfer {
    /// Construct a new blocking HTTP client with sensible connect/read timeouts.
    pub fn new() -> PlatformResult<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(format!("OpenWhisper/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|err| {
                PlatformError::Component(format!("failed to build HTTP client: {err}"))
            })?;
        Ok(Self { client })
    }

    pub(crate) fn send_range(
        mut req: reqwest::blocking::RequestBuilder,
        range_start: Option<u64>,
    ) -> PlatformResult<HttpRangeResponse> {
        if let Some(offset) = range_start {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let resp = req.send().map_err(|err| {
            PlatformError::Component(format!("download request failed: {}", err.without_url()))
        })?;
        let status = resp.status().as_u16();
        let content_length = resp.content_length();
        let content_range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        Ok(HttpRangeResponse {
            status,
            content_length,
            content_range,
            body: Box::new(resp),
        })
    }
}

impl HttpTransfer for ReqwestHttpTransfer {
    fn get_range(&self, url: &str, range_start: Option<u64>) -> PlatformResult<HttpRangeResponse> {
        Self::send_range(self.client.get(url), range_start)
    }
}

/// Download progress phases matching `download/verified_download.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadPhase {
    Downloading,
    Verifying,
    Extracting,
}

/// Options controlling [`VerifiedDownloader::download_file`].
#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    /// When `false` (default, matching `a03-quit-aborts-http`), canceling discards `<dest>.part`.
    /// When `true`, `<dest>.part` is preserved so a subsequent call resumes via `Range`.
    pub keep_partial_on_cancel: bool,
    /// Optional upper bound on accepted `size_bytes`.
    pub max_bytes: Option<u64>,
}

/// Resumable, SHA-256-verified file downloader.
pub struct VerifiedDownloader<'a> {
    transfer: &'a dyn HttpTransfer,
}

impl<'a> VerifiedDownloader<'a> {
    #[must_use]
    pub fn new(transfer: &'a dyn HttpTransfer) -> Self {
        Self { transfer }
    }

    /// Download `url` into `destination`, resuming from `<destination>.part` if present,
    /// validating exact byte length and SHA-256 digest before atomically committing.
    #[allow(clippy::too_many_arguments)]
    pub fn download_file<F>(
        &self,
        url: &str,
        destination: &Path,
        expected_size: u64,
        expected_sha256: &str,
        cancel: &CancelToken,
        options: &DownloadOptions,
        mut on_progress: F,
    ) -> PlatformResult<()>
    where
        F: FnMut(DownloadPhase, u64, u64),
    {
        if expected_size == 0 {
            return Err(PlatformError::Component(
                "The download has an invalid size.".to_owned(),
            ));
        }
        if let Some(cap) = options.max_bytes
            && expected_size > cap
        {
            return Err(PlatformError::Component(
                "The download exceeds the maximum allowed size.".to_owned(),
            ));
        }
        let expected_sha = expected_sha256.trim().to_ascii_lowercase();
        if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PlatformError::InvalidInput(
                "expected SHA-256 must be 64 hex characters".to_owned(),
            ));
        }

        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }

        // Fast-path: if destination already exists with matching size + digest, skip transfer.
        if let Ok(meta) = fs::symlink_metadata(destination)
            && meta.is_file()
            && meta.len() == expected_size
            && sha256_file_cancelable(destination, cancel)? == expected_sha
        {
            on_progress(DownloadPhase::Verifying, expected_size, expected_size);
            return Ok(());
        }

        let part_path = part_path_for(destination);
        if let Ok(meta) = fs::symlink_metadata(&part_path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(PlatformError::Component(
                    "The partial download is not a regular file.".to_owned(),
                ));
            }
            if meta.len() > expected_size {
                let _ = fs::remove_file(&part_path);
            }
        }

        let mut existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        if existing_len < expected_size {
            if cancel.is_canceled() {
                if !options.keep_partial_on_cancel {
                    let _ = fs::remove_file(&part_path);
                }
                return Err(PlatformError::Canceled(
                    "The download was canceled.".to_owned(),
                ));
            }

            let range_req = (existing_len > 0).then_some(existing_len);
            let mut resp = self.transfer.get_range(url, range_req)?;

            // Handle 416 Range Not Satisfiable by discarding partial and restarting from 0.
            if resp.status == 416 && range_req.is_some() {
                let _ = fs::remove_file(&part_path);
                existing_len = 0;
                resp = self.transfer.get_range(url, None)?;
            }

            let append_mode = match (range_req, resp.status) {
                (Some(offset), 206) => {
                    validate_content_range(resp.content_range.as_deref(), offset, expected_size)?;
                    true
                }
                (Some(_), 200) | (None, 200) => {
                    if let Some(cl) = resp.content_length
                        && cl != expected_size
                    {
                        let _ = fs::remove_file(&part_path);
                        return Err(PlatformError::Component(
                            "The download server returned an unexpected download size.".to_owned(),
                        ));
                    }
                    existing_len = 0;
                    false
                }
                (Some(_), code) => {
                    return Err(PlatformError::Component(format!(
                        "The download server returned HTTP {code}."
                    )));
                }
                (None, code) => {
                    return Err(PlatformError::Component(format!(
                        "The download server returned HTTP {code}."
                    )));
                }
            };

            let mut file = if append_mode {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&part_path)?
            } else {
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&part_path)?
            };

            let mut written = existing_len;
            let mut buf = [0u8; IO_CHUNK_BYTES];
            on_progress(DownloadPhase::Downloading, written, expected_size);

            loop {
                if cancel.is_canceled() {
                    drop(file);
                    if !options.keep_partial_on_cancel {
                        let _ = fs::remove_file(&part_path);
                    }
                    return Err(PlatformError::Canceled(
                        "The download was canceled.".to_owned(),
                    ));
                }

                let n = resp.body.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > expected_size {
                    drop(file);
                    let _ = fs::remove_file(&part_path);
                    return Err(PlatformError::Component(
                        "The download server returned more data than expected.".to_owned(),
                    ));
                }
                file.write_all(&buf[..n])?;
                on_progress(DownloadPhase::Downloading, written, expected_size);
            }

            file.flush()?;
            file.sync_all()?;
            drop(file);

            if written < expected_size {
                return Err(PlatformError::Component(format!(
                    "The download did not complete ({written} of {expected_size} bytes)."
                )));
            }
        }

        on_progress(DownloadPhase::Verifying, 0, expected_size);
        let actual_sha = match sha256_file_cancelable(&part_path, cancel) {
            Ok(digest) => digest,
            Err(PlatformError::Canceled(msg)) => {
                if !options.keep_partial_on_cancel {
                    let _ = fs::remove_file(&part_path);
                }
                return Err(PlatformError::Canceled(msg));
            }
            Err(other) => return Err(other),
        };
        if actual_sha != expected_sha {
            let _ = fs::remove_file(&part_path);
            return Err(PlatformError::Component(
                "The download failed its integrity check and was discarded. Please try again."
                    .to_owned(),
            ));
        }
        on_progress(DownloadPhase::Verifying, expected_size, expected_size);

        if cancel.is_canceled() {
            if !options.keep_partial_on_cancel {
                let _ = fs::remove_file(&part_path);
            }
            return Err(PlatformError::Canceled(
                "The download was canceled.".to_owned(),
            ));
        }

        replace_file_atomically(&part_path, destination)?;
        Ok(())
    }
}

fn part_path_for(destination: &Path) -> PathBuf {
    let mut os = destination.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn validate_content_range(
    header: Option<&str>,
    expected_start: u64,
    expected_total: u64,
) -> PlatformResult<()> {
    let raw = header.ok_or_else(|| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let rest = raw.trim().strip_prefix("bytes ").ok_or_else(|| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let (range_part, total_part) = rest.split_once('/').ok_or_else(|| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let (start_s, end_s) = range_part.split_once('-').ok_or_else(|| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let start: u64 = start_s.parse().map_err(|_| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let end: u64 = end_s.parse().map_err(|_| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;
    let total: u64 = total_part.parse().map_err(|_| {
        PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        )
    })?;

    if start != expected_start || total != expected_total || end < start || end >= total {
        return Err(PlatformError::Component(
            "The download server returned an invalid resume response.".to_owned(),
        ));
    }
    Ok(())
}

fn replace_file_atomically(from: &Path, to: &Path) -> PlatformResult<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            // On Windows, `fs::rename` can fail if destination exists; remove and retry.
            if to.exists() {
                fs::remove_file(to)?;
            }
            fs::rename(from, to)?;
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Safe ZIP Extraction
// ---------------------------------------------------------------------------

/// Validate a relative archive member path against zip-slip, control characters, and
/// Windows reserved device names.
pub fn validate_archive_member_path(raw: &str) -> PlatformResult<PathBuf> {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.bytes().any(|b| b < 32)
    {
        return Err(PlatformError::Component(format!(
            "unsafe archive entry path: '{raw}'"
        )));
    }

    let mut out = PathBuf::new();
    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || is_windows_reserved_name(segment)
        {
            return Err(PlatformError::Component(format!(
                "unsafe archive entry segment: '{raw}'"
            )));
        }
        out.push(segment);
    }
    Ok(out)
}

pub(crate) fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    if let Some(rest) = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
    {
        return matches!(rest, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9");
    }
    false
}

/// Extract the pinned NeMo and transcribe.cpp releases into the private install staging tree.
/// Unix releases contain a versioned root and chains of same-directory
/// library aliases. Resolve those to regular files without creating symlinks.
fn extract_runtime_tar(path: &Path, dest: &Path, cancel: &CancelToken) -> PlatformResult<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(File::open(path)?));
    let mut names = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut aliases = BTreeMap::new();
    let mut total = 0_u64;
    let mut buffer = vec![0_u8; IO_CHUNK_BYTES];
    let invalid =
        || PlatformError::Component("Invalid runtime archive member or library alias".into());
    for (i, entry) in archive.entries()?.enumerate() {
        if i >= MAX_COMPONENT_ARCHIVE_MEMBERS {
            return Err(invalid());
        }
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "Archive extraction canceled".into(),
            ));
        }
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let member = entry.path()?.into_owned();
        let member = member.to_str().ok_or_else(invalid)?;
        // `tar -czf ... .` emits a `./` root marker and prefixes every member with `./`.
        if kind.is_dir() && matches!(member, "." | "./") {
            continue;
        }
        let name = validate_archive_member_path(member.strip_prefix("./").unwrap_or(member))?;
        let rel = match name.iter().next().and_then(|v| v.to_str()) {
            Some(wrapper)
                if wrapper.starts_with("nemo-speech-")
                    || wrapper.starts_with("transcribe-native-") =>
            {
                name.iter().skip(1).collect()
            }
            _ => name,
        };
        if rel.as_os_str().is_empty() && kind.is_dir() {
            continue;
        }
        if !names.insert(rel.to_string_lossy().to_ascii_lowercase()) {
            return Err(invalid());
        }
        let out = dest.join(&rel);
        if kind.is_dir() {
            fs::create_dir_all(out)?;
            continue;
        }
        let parent = out.parent().ok_or_else(invalid)?;
        fs::create_dir_all(parent)?;
        if kind.is_symlink() {
            let target = entry.link_name()?.ok_or_else(invalid)?;
            let target = validate_archive_member_path(target.to_str().ok_or_else(invalid)?)?;
            if target.components().count() != 1 {
                return Err(invalid());
            }
            aliases.insert(out.clone(), parent.join(target));
            continue;
        }
        total = total.saturating_add(entry.size());
        if !kind.is_file() || total > MAX_COMPONENT_UNPACKED_BYTES {
            return Err(invalid());
        }
        let mut file = File::create_new(&out)?;
        loop {
            if cancel.is_canceled() {
                return Err(PlatformError::Canceled(
                    "Archive extraction canceled".into(),
                ));
            }
            let n = entry.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            file.write_all(&buffer[..n])?;
        }
        #[cfg(unix)]
        if entry.header().mode()? & 0o111 != 0 {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        files.insert(out);
    }
    for (alias, target) in &aliases {
        let mut source = target;
        for _ in 0..16 {
            let Some(next) = aliases.get(source) else {
                break;
            };
            source = next;
        }
        if !files.contains(source) {
            return Err(invalid());
        }
        if fs::hard_link(source, alias).is_err() {
            // Some filesystems forbid hard links. Count each copied alias
            // against the same extraction budget as the original libraries.
            let mut input = File::open(source)?;
            total = total.saturating_add(input.metadata()?.len());
            if total > MAX_COMPONENT_UNPACKED_BYTES {
                return Err(invalid());
            }
            let mut output = File::create_new(alias)?;
            std::io::copy(&mut input, &mut output)?;
            output.set_permissions(input.metadata()?.permissions())?;
        }
    }
    if files.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

/// Safely extract a ZIP archive into `dest_dir`, rejecting symlinks, path traversal,
/// and excessive unpacked size, while checking `cancel` between entries and chunks.
pub fn extract_zip_safely(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &CancelToken,
) -> PlatformResult<u64> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(archive_path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|err| PlatformError::Component(format!("invalid component archive: {err}")))?;

    if zip.len() > MAX_COMPONENT_ARCHIVE_MEMBERS {
        return Err(PlatformError::Component(
            "component archive exceeds maximum entry count".to_owned(),
        ));
    }

    let mut total_bytes = 0u64;
    let mut seen_ci: BTreeSet<String> = BTreeSet::new();
    let mut buf = [0u8; IO_CHUNK_BYTES];

    for i in 0..zip.len() {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "archive extraction canceled".to_owned(),
            ));
        }

        let mut entry = zip.by_index(i).map_err(|err| {
            PlatformError::Component(format!("failed reading archive entry: {err}"))
        })?;

        // Reject Unix symlinks encoded in external_attr (mode 0o120000).
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err(PlatformError::Component(format!(
                "component archive contains symlink entry '{}'",
                entry.name()
            )));
        }

        let rel = validate_archive_member_path(entry.name())?;
        let key_ci = rel.to_string_lossy().to_ascii_lowercase();
        if !seen_ci.insert(key_ci) {
            return Err(PlatformError::Component(format!(
                "component archive has duplicate entry '{}'",
                entry.name()
            )));
        }

        let out_path = dest_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out_file = File::create(&out_path)?;
        loop {
            if cancel.is_canceled() {
                drop(out_file);
                return Err(PlatformError::Canceled(
                    "archive extraction canceled".to_owned(),
                ));
            }
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > MAX_COMPONENT_UNPACKED_BYTES {
                return Err(PlatformError::Component(
                    "component archive exceeds maximum unpacked size".to_owned(),
                ));
            }
            out_file.write_all(&buf[..n])?;
        }
        out_file.flush()?;
    }

    Ok(total_bytes)
}

/// Safely extract a `.tar.gz` / `.tgz` archive into `dest_dir` using `flate2::read::GzDecoder`
/// and a pure-Rust USTAR/PAX reader, matching every safety invariant of [`extract_zip_safely`]:
/// strict path-traversal rejection, zero symlinks/hardlinks/device nodes, bounded member count
/// and total unpacked bytes, case-insensitive duplicate detection, and cooperative cancellation.
pub fn extract_tar_gz_safely(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &CancelToken,
) -> PlatformResult<u64> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(archive_path)?;
    let mut decoder = flate2::read::GzDecoder::new(file);

    let mut total_bytes = 0u64;
    let mut member_count = 0usize;
    let mut seen_ci: BTreeSet<String> = BTreeSet::new();
    let mut header = [0u8; 512];
    let mut buf = [0u8; IO_CHUNK_BYTES];
    let mut next_pax_path: Option<String> = None;
    let mut next_pax_size: Option<u64> = None;
    let mut next_gnu_longname: Option<String> = None;
    let mut global_pax_path: Option<String> = None;

    loop {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "archive extraction canceled".to_owned(),
            ));
        }

        if !read_tar_header_block(&mut decoder, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            // Standard tar end-of-archive marker (two 512-byte zero blocks, or single at EOF).
            if !read_tar_header_block(&mut decoder, &mut header)? || header.iter().all(|&b| b == 0)
            {
                break;
            }
            return Err(PlatformError::Component(
                "corrupt tar archive: unexpected data after zero block".to_owned(),
            ));
        }

        verify_tar_checksum(&header)?;
        let typeflag = header[156];
        let header_size = parse_tar_size(&header[124..136])?;
        let entry_size = next_pax_size.take().unwrap_or(header_size);
        let pad_len = (512 - (entry_size % 512)) % 512;

        // Handle PAX extended headers (`x` = next entry, `g` = global) and GNU longname (`L`).
        if matches!(typeflag, b'x' | b'g' | b'L') {
            if entry_size > 1024 * 1024 {
                return Err(PlatformError::Component(
                    "tar extended header exceeds 1 MiB limit".to_owned(),
                ));
            }
            let mut meta = vec![0u8; entry_size as usize];
            decoder.read_exact(&mut meta).map_err(|err| {
                PlatformError::Component(format!("failed reading tar metadata entry: {err}"))
            })?;
            skip_tar_bytes(&mut decoder, pad_len)?;

            if typeflag == b'L' {
                let raw = String::from_utf8_lossy(&meta);
                next_gnu_longname = Some(raw.trim_end_matches('\0').to_owned());
            } else {
                let (pax_path, pax_size) = parse_pax_records(&meta)?;
                if typeflag == b'x' {
                    if pax_path.is_some() {
                        next_pax_path = pax_path;
                    }
                    if pax_size.is_some() {
                        next_pax_size = pax_size;
                    }
                } else if pax_path.is_some() {
                    global_pax_path = pax_path;
                }
            }
            continue;
        }

        member_count += 1;
        if member_count > MAX_COMPONENT_ARCHIVE_MEMBERS {
            return Err(PlatformError::Component(
                "component archive exceeds maximum entry count".to_owned(),
            ));
        }

        let raw_name = next_pax_path
            .take()
            .or_else(|| next_gnu_longname.take())
            .or_else(|| global_pax_path.clone())
            .unwrap_or_else(|| parse_ustar_path(&header));

        // Reject symlinks ('2'), hardlinks ('1'), char/block devices ('3'/'4'), FIFOs ('6'), etc.
        let is_dir = match typeflag {
            b'0' | b'\0' => false,
            b'5' => true,
            b'1' => {
                return Err(PlatformError::Component(format!(
                    "component archive contains hardlink entry '{raw_name}'"
                )));
            }
            b'2' => {
                return Err(PlatformError::Component(format!(
                    "component archive contains symlink entry '{raw_name}'"
                )));
            }
            b'3' | b'4' | b'6' => {
                return Err(PlatformError::Component(format!(
                    "component archive contains special device/FIFO entry '{raw_name}'"
                )));
            }
            other => {
                return Err(PlatformError::Component(format!(
                    "component archive contains unsupported tar entry type '{other}' for '{raw_name}'"
                )));
            }
        };

        // Allow top-level `.` or `./` directory marker commonly emitted by `tar -czf ... .`,
        // and strip a single benign leading `./` prefix without ever stripping `../` or `/`.
        let normalized_name = if raw_name == "." || raw_name == "./" {
            if is_dir {
                skip_tar_bytes(&mut decoder, entry_size + pad_len)?;
                continue;
            }
            raw_name.as_str()
        } else {
            raw_name.strip_prefix("./").unwrap_or(raw_name.as_str())
        };

        let rel = validate_archive_member_path(normalized_name)?;
        let key_ci = rel.to_string_lossy().to_ascii_lowercase();
        if !seen_ci.insert(key_ci) {
            return Err(PlatformError::Component(format!(
                "component archive has duplicate entry '{raw_name}'"
            )));
        }

        let out_path = dest_dir.join(&rel);
        if is_dir {
            fs::create_dir_all(&out_path)?;
            skip_tar_bytes(&mut decoder, entry_size + pad_len)?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out_file = File::create(&out_path)?;
        let mut remaining = entry_size;
        while remaining > 0 {
            if cancel.is_canceled() {
                drop(out_file);
                return Err(PlatformError::Canceled(
                    "archive extraction canceled".to_owned(),
                ));
            }
            let to_read = (remaining as usize).min(buf.len());
            let n = decoder.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(PlatformError::Component(format!(
                    "truncated tar archive while reading '{raw_name}'"
                )));
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > MAX_COMPONENT_UNPACKED_BYTES {
                return Err(PlatformError::Component(
                    "component archive exceeds maximum unpacked size".to_owned(),
                ));
            }
            out_file.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        out_file.flush()?;
        skip_tar_bytes(&mut decoder, pad_len)?;
    }

    Ok(total_bytes)
}

/// Dispatches safe archive extraction based on filename extension (`.tar.gz` / `.tgz` vs `.zip`).
pub fn extract_archive_safely(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &CancelToken,
) -> PlatformResult<u64> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safely(archive_path, dest_dir, cancel)
    } else {
        extract_zip_safely(archive_path, dest_dir, cancel)
    }
}

fn read_tar_header_block<R: Read>(reader: &mut R, header: &mut [u8; 512]) -> PlatformResult<bool> {
    let mut offset = 0usize;
    while offset < 512 {
        let n = reader.read(&mut header[offset..])?;
        if n == 0 {
            if offset == 0 {
                return Ok(false);
            }
            return Err(PlatformError::Component(
                "truncated tar header block".to_owned(),
            ));
        }
        offset += n;
    }
    Ok(true)
}

fn skip_tar_bytes<R: Read>(reader: &mut R, mut remaining: u64) -> PlatformResult<()> {
    let mut discard = [0u8; 512];
    while remaining > 0 {
        let to_read = (remaining as usize).min(discard.len());
        let n = reader.read(&mut discard[..to_read])?;
        if n == 0 {
            return Err(PlatformError::Component(
                "truncated tar archive while skipping padding".to_owned(),
            ));
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn verify_tar_checksum(header: &[u8; 512]) -> PlatformResult<()> {
    let stored = parse_tar_octal(&header[148..156])?;
    let mut computed: u64 = 0;
    for (idx, &byte) in header.iter().enumerate() {
        if (148..156).contains(&idx) {
            computed += u64::from(b' ');
        } else {
            computed += u64::from(byte);
        }
    }
    if computed != stored {
        return Err(PlatformError::Component(format!(
            "corrupt tar header checksum (expected {stored}, computed {computed})"
        )));
    }
    Ok(())
}

fn parse_tar_octal(field: &[u8]) -> PlatformResult<u64> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let text = std::str::from_utf8(&field[..end])
        .map_err(|_| PlatformError::Component("invalid UTF-8 in tar numeric field".to_owned()))?
        .trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| {
        PlatformError::Component(format!("invalid octal field in tar header: '{text}'"))
    })
}

fn parse_tar_size(field: &[u8]) -> PlatformResult<u64> {
    if let Some(&first) = field.first()
        && first & 0x80 != 0
    {
        // GNU base-256 positive integer encoding.
        let mut val = u64::from(first & 0x7F);
        for &b in &field[1..] {
            val = val
                .checked_shl(8)
                .and_then(|v| v.checked_add(u64::from(b)))
                .ok_or_else(|| PlatformError::Component("tar size overflow".to_owned()))?;
        }
        return Ok(val);
    }
    parse_tar_octal(field)
}

fn parse_ustar_path(header: &[u8; 512]) -> String {
    let name_end = header[0..100].iter().position(|&b| b == 0).unwrap_or(100);
    let name = String::from_utf8_lossy(&header[0..name_end]);
    let prefix_end = header[345..500].iter().position(|&b| b == 0).unwrap_or(155);
    let prefix = String::from_utf8_lossy(&header[345..345 + prefix_end]);
    if prefix.is_empty() {
        name.into_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

fn parse_pax_records(data: &[u8]) -> PlatformResult<(Option<String>, Option<u64>)> {
    let mut path = None;
    let mut size = None;
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|&b| b == b' ') else {
            return Err(PlatformError::Component(
                "malformed PAX extended header record".to_owned(),
            ));
        };
        let len_str = std::str::from_utf8(&data[pos..pos + sp])
            .map_err(|_| PlatformError::Component("invalid PAX record length".to_owned()))?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| PlatformError::Component("invalid PAX record length".to_owned()))?;
        if rec_len == 0 || pos + rec_len > data.len() || rec_len <= sp + 2 {
            return Err(PlatformError::Component(
                "out-of-bounds PAX extended header record".to_owned(),
            ));
        }
        let body = &data[pos + sp + 1..pos + rec_len - 1];
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let key = std::str::from_utf8(&body[..eq]).unwrap_or("");
            let val = std::str::from_utf8(&body[eq + 1..]).unwrap_or("");
            if key == "path" {
                path = Some(val.to_owned());
            } else if key == "size"
                && let Ok(parsed) = val.parse::<u64>()
            {
                size = Some(parsed);
            }
        }
        pos += rec_len;
    }
    Ok((path, size))
}

// ---------------------------------------------------------------------------
// Component Leases & Restart-Staged Component Store (a14-staged-component-change)
// ---------------------------------------------------------------------------

/// Tracks which native runtime components are currently loaded in-process.
///
/// Because `NeMo-Speech.cpp` 0.1.0 cannot be safely `FreeLibrary`'d before process exit,
/// updating or removing a leased component stages the change under `.pending/` for the
/// next startup (`a14-staged-component-change`).
#[derive(Debug, Default, Clone)]
pub struct ComponentLeases {
    loaded: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl ComponentLeases {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `component_id` as loaded in this process; returns an RAII guard.
    #[must_use]
    pub fn acquire(&self, component_id: impl Into<String>) -> ComponentLeaseGuard {
        let id = component_id.into();
        let mut guard = self.loaded.lock().expect("component leases lock");
        *guard.entry(id.clone()).or_insert(0) += 1;
        ComponentLeaseGuard {
            component_id: id,
            loaded: Arc::clone(&self.loaded),
            pinned_until_exit: false,
        }
    }

    /// Permanently mark `component_id` as loaded until process exit (for `NeMo-Speech.cpp`).
    pub fn pin_until_exit(&self, component_id: impl Into<String>) {
        let mut guard = self.loaded.lock().expect("component leases lock");
        *guard.entry(component_id.into()).or_insert(0) += 1;
    }

    /// Returns `true` if `component_id` is currently loaded in-process.
    #[must_use]
    pub fn is_loaded(&self, component_id: &str) -> bool {
        self.loaded
            .lock()
            .expect("component leases lock")
            .get(component_id)
            .copied()
            .unwrap_or(0)
            > 0
    }
}

/// RAII lease guard decrementing the load refcount on drop (unless pinned until exit).
#[derive(Debug)]
pub struct ComponentLeaseGuard {
    component_id: String,
    loaded: Arc<Mutex<BTreeMap<String, usize>>>,
    pinned_until_exit: bool,
}

impl ComponentLeaseGuard {
    /// Prevent releasing the lease on drop (for runtimes that stay loaded until exit).
    pub fn pin_until_exit(mut self) {
        self.pinned_until_exit = true;
    }
}

impl Drop for ComponentLeaseGuard {
    fn drop(&mut self) {
        if self.pinned_until_exit {
            return;
        }
        if let Ok(mut guard) = self.loaded.lock()
            && let Some(count) = guard.get_mut(&self.component_id)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.remove(&self.component_id);
            }
        }
    }
}

/// Outcome of a component install or uninstall call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOutcome {
    /// Applied immediately on disk.
    Done,
    /// Staged under `.pending/` because the component is currently loaded in-process.
    StagedForRestart,
}

/// Serializable manifest written inside each installed component directory (`manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentManifest {
    pub component_id: String,
    pub version: String,
    pub platform: String,
    pub component_api: u32,
    #[serde(default)]
    pub archive_sha256: Option<String>,
}

/// User-facing status description for staged component changes (`a14-staged-component-change`).
#[must_use]
pub fn describe_staged_change(staged: StagedChange) -> Option<&'static str> {
    match staged {
        StagedChange::None => None,
        StagedChange::Install => Some("Restart RustyWhisper to finish installing the component."),
        StagedChange::Removal => Some("Restart RustyWhisper to finish removing the component."),
    }
}

static NEXT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Disk-backed component store implementing crash-safe swaps, restart staging, and startup recovery.
#[derive(Debug, Clone)]
pub struct ComponentStore {
    root: PathBuf,
    leases: ComponentLeases,
    downloads: Arc<Mutex<BTreeMap<String, CancelToken>>>,
}

/// Held for the lifetime of one runtime download, including verification and extraction.
pub struct RuntimeDownload {
    downloads: Arc<Mutex<BTreeMap<String, CancelToken>>>,
    id: String,
    token: CancelToken,
}

impl RuntimeDownload {
    #[must_use]
    pub fn token(&self) -> &CancelToken {
        &self.token
    }
}

impl Drop for RuntimeDownload {
    fn drop(&mut self) {
        self.downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl ComponentStore {
    /// Loaded native libraries remain mapped until process exit. Never swap
    /// files from underneath the runtime, even if model initialization fails.
    pub fn pin_runtime(&self, component_id: &str) {
        if !self.leases.is_loaded(component_id) {
            self.leases.pin_until_exit(component_id);
        }
    }

    #[must_use]
    pub fn new(root: impl Into<PathBuf>, leases: ComponentLeases) -> Self {
        Self {
            root: root.into(),
            leases,
            downloads: Arc::default(),
        }
    }

    #[must_use]
    pub fn begin_runtime_download(
        &self,
        id: &str,
        shutdown: &CancelToken,
    ) -> Option<RuntimeDownload> {
        let mut items = self
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if items.contains_key(id) {
            return None;
        }
        let token = shutdown.child();
        items.insert(id.into(), token.clone());
        Some(RuntimeDownload {
            downloads: self.downloads.clone(),
            id: id.into(),
            token,
        })
    }

    #[must_use]
    pub fn runtime_downloading(&self, id: &str) -> bool {
        self.downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }

    pub fn cancel_runtime_download(&self, id: &str) -> bool {
        let items = self
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(token) = items.get(id) else {
            return false;
        };
        token.cancel();
        true
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn component_dir(&self, component_id: &str) -> PathBuf {
        self.root.join(component_id)
    }

    #[must_use]
    pub fn staging_dir(&self) -> PathBuf {
        self.root.join(".staging")
    }

    #[must_use]
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(".cache")
    }

    #[must_use]
    pub fn pending_dir(&self) -> PathBuf {
        self.root.join(".pending")
    }

    fn pending_install_dir(&self, component_id: &str) -> PathBuf {
        self.pending_dir().join(component_id)
    }

    fn pending_remove_marker(&self, component_id: &str) -> PathBuf {
        self.pending_dir().join(format!("{component_id}.remove"))
    }

    fn old_dir(&self, component_id: &str) -> PathBuf {
        self.root.join(format!("{component_id}.old"))
    }

    fn is_complete_tree(dir: &Path) -> bool {
        dir.is_dir() && dir.join(INSTALLED_SENTINEL).is_file()
    }

    /// Returns `true` only when the component directory has its completion sentinel `.installed`.
    #[must_use]
    pub fn is_installed(&self, component_id: &str) -> bool {
        Self::is_complete_tree(&self.component_dir(component_id))
    }

    /// Read and validate `<root>/<component_id>/manifest.json`.
    #[must_use]
    pub fn read_manifest(&self, component_id: &str) -> Option<ComponentManifest> {
        let path = self
            .component_dir(component_id)
            .join(COMPONENT_MANIFEST_FILE);
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Report any staged update or removal waiting for the next restart (`a14-staged-component-change`).
    #[must_use]
    pub fn staged_change(&self, component_id: &str) -> StagedChange {
        if self.pending_remove_marker(component_id).is_file() {
            return StagedChange::Removal;
        }
        if Self::is_complete_tree(&self.pending_install_dir(component_id)) {
            return StagedChange::Install;
        }
        StagedChange::None
    }

    /// Download, verify, extract, and install (or stage for restart if loaded) a ZIP or tar.gz component archive.
    #[allow(clippy::too_many_arguments)]
    pub fn install_from_archive<F>(
        &self,
        transfer: &dyn HttpTransfer,
        manifest: &ComponentManifest,
        archive_url: &str,
        archive_name: &str,
        expected_size: u64,
        expected_sha256: &str,
        cancel: &CancelToken,
        mut on_progress: F,
    ) -> PlatformResult<ChangeOutcome>
    where
        F: FnMut(DownloadPhase, u64, u64),
    {
        fs::create_dir_all(self.cache_dir())?;
        let archive_path = self.cache_dir().join(archive_name);

        let downloader = VerifiedDownloader::new(transfer);
        downloader.download_file(
            archive_url,
            &archive_path,
            expected_size,
            expected_sha256,
            cancel,
            &DownloadOptions::default(),
            &mut on_progress,
        )?;

        on_progress(DownloadPhase::Extracting, 0, expected_size);
        let outcome = self.install_tree(
            manifest,
            |stage_dir| {
                if manifest.component_id == catalog::component_id::ONNXRUNTIME_CPU {
                    crate::speaker::extract_cpu_runtime(&archive_path, stage_dir, cancel)?;
                } else if archive_name.ends_with(".tar.gz") {
                    extract_runtime_tar(&archive_path, stage_dir, cancel)?;
                } else {
                    extract_archive_safely(&archive_path, stage_dir, cancel)?;
                }
                Ok(())
            },
            cancel,
        )?;
        on_progress(DownloadPhase::Extracting, expected_size, expected_size);
        let _ = fs::remove_file(&archive_path);
        Ok(outcome)
    }

    /// Assemble a component tree via `fill` inside `.staging/`, write `manifest.json` and
    /// `.installed`, and either swap it into place immediately or stage it under `.pending/`
    /// when the component is currently loaded in-process.
    pub fn install_tree<F>(
        &self,
        manifest: &ComponentManifest,
        fill: F,
        cancel: &CancelToken,
    ) -> PlatformResult<ChangeOutcome>
    where
        F: FnOnce(&Path) -> PlatformResult<()>,
    {
        validate_component_id(&manifest.component_id)?;
        fs::create_dir_all(self.staging_dir())?;

        let seq = NEXT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_dir = self.staging_dir().join(format!(
            "{}.{}.{seq}",
            manifest.component_id,
            std::process::id()
        ));
        if stage_dir.exists() {
            let _ = fs::remove_dir_all(&stage_dir);
        }
        fs::create_dir_all(&stage_dir)?;

        let result = (|| -> PlatformResult<ChangeOutcome> {
            fill(&stage_dir)?;
            if cancel.is_canceled() {
                return Err(PlatformError::Canceled(
                    "component install canceled".to_owned(),
                ));
            }

            // Write manifest.json and completion sentinel last.
            let manifest_json = serde_json::to_string_pretty(manifest).map_err(|err| {
                PlatformError::Component(format!("failed serializing component manifest: {err}"))
            })?;
            fs::write(stage_dir.join(COMPONENT_MANIFEST_FILE), manifest_json)?;
            fs::write(stage_dir.join(INSTALLED_SENTINEL), &manifest.version)?;

            if cancel.is_canceled() {
                return Err(PlatformError::Canceled(
                    "component install canceled".to_owned(),
                ));
            }

            if self.leases.is_loaded(&manifest.component_id) {
                fs::create_dir_all(self.pending_dir())?;
                // Clear any prior staged removal or staged install for this id.
                let _ = fs::remove_file(self.pending_remove_marker(&manifest.component_id));
                let pending_dest = self.pending_install_dir(&manifest.component_id);
                if pending_dest.exists() {
                    let _ = fs::remove_dir_all(&pending_dest);
                }
                fs::rename(&stage_dir, &pending_dest)?;
                Ok(ChangeOutcome::StagedForRestart)
            } else {
                // Clear stale pending markers when applying directly.
                let _ = fs::remove_file(self.pending_remove_marker(&manifest.component_id));
                let pending_dest = self.pending_install_dir(&manifest.component_id);
                if pending_dest.exists() {
                    let _ = fs::remove_dir_all(&pending_dest);
                }
                self.swap_tree_into_place(&manifest.component_id, &stage_dir)?;
                Ok(ChangeOutcome::Done)
            }
        })();

        if result.is_err() {
            let _ = fs::remove_dir_all(&stage_dir);
        }
        result
    }

    /// Remove a component, or stage its removal for next startup if currently loaded.
    pub fn uninstall(&self, component_id: &str) -> PlatformResult<ChangeOutcome> {
        validate_component_id(component_id)?;
        if self.leases.is_loaded(component_id) {
            fs::create_dir_all(self.pending_dir())?;
            let pending_install = self.pending_install_dir(component_id);
            if pending_install.exists() {
                let _ = fs::remove_dir_all(&pending_install);
            }
            fs::write(self.pending_remove_marker(component_id), b"remove\n")?;
            return Ok(ChangeOutcome::StagedForRestart);
        }

        let target = self.component_dir(component_id);
        if !target.exists() {
            return Ok(ChangeOutcome::Done);
        }
        let old = self.old_dir(component_id);
        if old.exists() {
            let _ = fs::remove_dir_all(&old);
        }
        fs::rename(&target, &old)?;
        let _ = fs::remove_dir_all(&old);
        Ok(ChangeOutcome::Done)
    }

    fn swap_tree_into_place(&self, component_id: &str, stage_dir: &Path) -> PlatformResult<()> {
        let dest = self.component_dir(component_id);
        let old = self.old_dir(component_id);
        if old.exists() {
            let _ = fs::remove_dir_all(&old);
        }

        let had_existing = dest.exists();
        if had_existing {
            fs::rename(&dest, &old)?;
        }

        if let Err(err) = fs::rename(stage_dir, &dest) {
            if had_existing && old.exists() && !dest.exists() {
                let _ = fs::rename(&old, &dest);
            }
            return Err(PlatformError::Io(err));
        }

        if had_existing {
            let _ = fs::remove_dir_all(&old);
        }
        Ok(())
    }

    /// Startup recovery: remove `.staging/`, restore any complete `<id>.old` whose `<id>`
    /// is missing, and delete superseded or incomplete `<id>.old` directories.
    pub fn prune_orphans(&self) -> PlatformResult<()> {
        if self.staging_dir().exists() {
            let _ = fs::remove_dir_all(self.staging_dir());
        }
        if !self.root.exists() {
            return Ok(());
        }

        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(component_id) = name_str.strip_suffix(".old") else {
                continue;
            };
            let old_path = entry.path();
            let active_path = self.component_dir(component_id);
            if Self::is_complete_tree(&old_path) && !Self::is_complete_tree(&active_path) {
                if active_path.exists() {
                    let _ = fs::remove_dir_all(&active_path);
                }
                if let Err(err) = fs::rename(&old_path, &active_path) {
                    tracing::warn!(
                        component_id,
                        error = %err,
                        "failed to recover orphaned .old component directory; keeping it"
                    );
                }
            } else {
                let _ = fs::remove_dir_all(&old_path);
            }
        }
        Ok(())
    }

    /// Apply all restart-staged component installs and removals in `.pending/` before any
    /// speech runtime library is loaded (`a14-staged-component-change`).
    ///
    /// Returns the list of component IDs settled.
    pub fn settle_staged_changes(&self) -> PlatformResult<Vec<String>> {
        let pending = self.pending_dir();
        if !pending.is_dir() {
            return Ok(Vec::new());
        }

        let mut settled = Vec::new();
        for entry in fs::read_dir(&pending)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };

            if let Some(component_id) = name_str.strip_suffix(".remove") {
                if self.leases.is_loaded(component_id) {
                    continue;
                }
                let target = self.component_dir(component_id);
                if target.exists() {
                    let old = self.old_dir(component_id);
                    if old.exists() {
                        let _ = fs::remove_dir_all(&old);
                    }
                    if fs::rename(&target, &old).is_ok() {
                        let _ = fs::remove_dir_all(&old);
                    }
                }
                let _ = fs::remove_file(&path);
                settled.push(component_id.to_owned());
            } else if path.is_dir() {
                if self.leases.is_loaded(name_str) {
                    continue;
                }
                if Self::is_complete_tree(&path) {
                    if self.swap_tree_into_place(name_str, &path).is_ok() {
                        settled.push(name_str.to_owned());
                    }
                } else {
                    // Incomplete staged tree from an interrupted write — discard safely.
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
        Ok(settled)
    }
}

fn validate_component_id(component_id: &str) -> PlatformResult<()> {
    if component_id.is_empty()
        || component_id.contains('/')
        || component_id.contains('\\')
        || component_id.contains("..")
        || component_id.starts_with('.')
    {
        return Err(PlatformError::InvalidInput(format!(
            "invalid component id: '{component_id}'"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hard-Link Adoption of Existing NeMo-Speech.cpp Runtimes & GGUF Models
// ---------------------------------------------------------------------------

/// Expected runtime file pins for a model adoption check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelArtifactPin {
    pub name: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Discovered adoptable native runtime component in another OpenWhisper root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptableComponent {
    pub component_id: String,
    pub source_dir: PathBuf,
    pub version: String,
}

/// Discovered adoptable speech model in another OpenWhisper root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptableModel {
    pub model_key: String,
    pub source_dir: PathBuf,
    pub artifacts: Vec<ModelArtifactPin>,
}

/// Discovery report returned by [`ComponentAdopter::discover`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdoptionDiscovery {
    pub components: Vec<AdoptableComponent>,
    pub models: Vec<AdoptableModel>,
}

/// Returns `true` if `rel_path` belongs to an embedded Python runtime that must NOT be
/// adopted into native `openwhisper-rs` (`a14-in-process-runtime-copy`).
#[must_use]
pub fn is_python_runtime_path(rel_path: &Path) -> bool {
    for comp in rel_path.components() {
        let s = comp.as_os_str().to_string_lossy().to_ascii_lowercase();
        if matches!(
            s.as_str(),
            "python" | "python3" | "lib" | "dlls" | "scripts" | "__pycache__" | "site-packages"
        ) {
            return true;
        }
    }
    if let Some(file_name) = rel_path.file_name().and_then(|n| n.to_str()) {
        let lower = file_name.to_ascii_lowercase();
        if lower == "python.exe"
            || lower == "pythonw.exe"
            || lower == "pyvenv.cfg"
            || lower.starts_with("python3") && (lower.ends_with(".dll") || lower.ends_with(".zip"))
            || lower.ends_with(".py")
            || lower.ends_with(".pyc")
            || lower.ends_with(".pyo")
            || lower.ends_with(".pth")
        {
            return true;
        }
    }
    false
}

/// Hard-link adopter for existing `NeMo-Speech.cpp` runtimes and Parakeet/Orukeet `.gguf` models.
pub struct ComponentAdopter {
    store: ComponentStore,
    models_root: PathBuf,
    source_roots: Vec<PathBuf>,
    force_copy_fallback: bool,
}

impl ComponentAdopter {
    #[must_use]
    pub fn new(
        store: ComponentStore,
        models_root: impl Into<PathBuf>,
        source_roots: Vec<PathBuf>,
    ) -> Self {
        Self {
            store,
            models_root: models_root.into(),
            source_roots,
            force_copy_fallback: false,
        }
    }

    /// Force chunked copy fallback instead of `fs::hard_link` (for cross-volume/cancel testing).
    #[must_use]
    pub fn with_force_copy_fallback(mut self, force: bool) -> Self {
        self.force_copy_fallback = force;
        self
    }

    /// Scan `source_roots` for adoptable `NeMo-Speech.cpp` runtimes and catalog speech models
    /// that are not yet installed in our own target roots.
    #[must_use]
    pub fn discover(&self) -> AdoptionDiscovery {
        let mut discovery = AdoptionDiscovery::default();
        let mut seen_components = BTreeSet::new();
        let mut seen_models = BTreeSet::new();

        let known_runtime_ids = [
            catalog::component_id::ASR_NVIDIA_CPU,
            catalog::component_id::ASR_NVIDIA_CUDA,
            catalog::component_id::ASR_NVIDIA_VULKAN,
            catalog::component_id::ASR_NVIDIA_METAL,
            catalog::component_id::ONNXRUNTIME_CPU,
        ];

        for root in &self.source_roots {
            let comps_dir = root.join("components");
            for comp_id in known_runtime_ids {
                if seen_components.contains(comp_id) || self.store.is_installed(comp_id) {
                    continue;
                }
                let src = comps_dir.join(comp_id);
                if src.is_dir() && src.join(INSTALLED_SENTINEL).is_file() {
                    let version = fs::read_to_string(src.join(INSTALLED_SENTINEL))
                        .map(|s| s.trim().to_owned())
                        .unwrap_or_else(|_| "0.1.0".to_owned());
                    if has_native_runtime_library(&src) {
                        seen_components.insert(comp_id.to_owned());
                        discovery.components.push(AdoptableComponent {
                            component_id: comp_id.to_owned(),
                            source_dir: src,
                            version,
                        });
                    }
                }
            }

            let models_dir = root.join("speech-models");
            for desc in catalog::SPEECH_MODELS {
                if desc.artifacts.is_empty()
                    || seen_models.contains(desc.key)
                    || self.is_model_installed(desc.key)
                {
                    continue;
                }
                let src = models_dir.join(desc.key);
                if !src.is_dir() || !src.join(MODEL_INSTALLED_FILE).is_file() {
                    continue;
                }
                let pins: Vec<ModelArtifactPin> = desc
                    .artifacts
                    .iter()
                    .map(|a| ModelArtifactPin {
                        name: a.name.to_owned(),
                        sha256: a.sha256.to_owned(),
                        size_bytes: a.size_bytes,
                    })
                    .collect();
                let all_present = pins.iter().all(|p| {
                    fs::metadata(src.join(&p.name))
                        .map(|m| m.is_file() && m.len() == p.size_bytes)
                        .unwrap_or(false)
                });
                if all_present {
                    seen_models.insert(desc.key.to_owned());
                    discovery.models.push(AdoptableModel {
                        model_key: desc.key.to_owned(),
                        source_dir: src,
                        artifacts: pins,
                    });
                }
            }
        }

        discovery
    }

    /// Returns `true` if `model_key` already has its committed `installed.json` in our target root.
    #[must_use]
    pub fn is_model_installed(&self, model_key: &str) -> bool {
        self.models_root
            .join(model_key)
            .join(MODEL_INSTALLED_FILE)
            .is_file()
    }

    /// Adopt a native runtime component from `source_dir` via hard-links (skipping Python runtime
    /// files and source manifest/sentinel). Canceling cleans up staging with zero half-adopted state.
    pub fn adopt_component_from(
        &self,
        component_id: &str,
        source_dir: &Path,
        version: &str,
        platform: &str,
        cancel: &CancelToken,
    ) -> PlatformResult<ChangeOutcome> {
        if !source_dir.is_dir() {
            return Err(PlatformError::Component(format!(
                "source component directory '{}' does not exist",
                source_dir.display()
            )));
        }

        let manifest = ComponentManifest {
            component_id: component_id.to_owned(),
            version: version.to_owned(),
            platform: platform.to_owned(),
            component_api: catalog::COMPONENT_API_VERSION,
            archive_sha256: None,
        };

        self.store.install_tree(
            &manifest,
            |stage_dir| {
                copy_or_link_runtime_tree(
                    source_dir,
                    source_dir,
                    stage_dir,
                    self.force_copy_fallback,
                    cancel,
                )
            },
            cancel,
        )
    }

    /// Adopt a speech model (e.g. Parakeet/Orukeet `.gguf` artifacts) from `source_dir` into
    /// `models_root/<model_key>/`, verifying every artifact's SHA-256 before atomic publish.
    ///
    /// Canceling at any point removes the temporary staging folder and leaves nothing half-adopted.
    pub fn adopt_model_from(
        &self,
        model_key: &str,
        source_dir: &Path,
        artifacts: &[ModelArtifactPin],
        cancel: &CancelToken,
    ) -> PlatformResult<()> {
        validate_component_id(model_key)?;
        if artifacts.is_empty() {
            return Err(PlatformError::Component(format!(
                "model '{model_key}' has no pinned artifacts"
            )));
        }

        fs::create_dir_all(&self.models_root)?;
        let stage_root = self.models_root.join(".staging");
        fs::create_dir_all(&stage_root)?;
        let seq = NEXT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_dir = stage_root.join(format!("{model_key}.{}.{seq}", std::process::id()));
        fs::create_dir_all(&stage_dir)?;

        let result = (|| -> PlatformResult<()> {
            for pin in artifacts {
                if cancel.is_canceled() {
                    return Err(PlatformError::Canceled(
                        "model adoption canceled".to_owned(),
                    ));
                }
                let src = source_dir.join(&pin.name);
                let meta = fs::symlink_metadata(&src).map_err(|_| {
                    PlatformError::Component(format!("missing model artifact '{}'", src.display()))
                })?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(PlatformError::Component(format!(
                        "model artifact '{}' is not a regular file",
                        src.display()
                    )));
                }
                if meta.len() != pin.size_bytes {
                    return Err(PlatformError::Component(format!(
                        "model artifact '{}' size mismatch (expected {}, got {})",
                        pin.name,
                        pin.size_bytes,
                        meta.len()
                    )));
                }

                let dst = stage_dir.join(&pin.name);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                link_or_copy_file(&src, &dst, self.force_copy_fallback, cancel)?;

                let actual_sha = sha256_file_cancelable(&dst, cancel)?;
                if !actual_sha.eq_ignore_ascii_case(&pin.sha256) {
                    return Err(PlatformError::Component(format!(
                        "model artifact '{}' failed SHA-256 verification",
                        pin.name
                    )));
                }
            }

            if cancel.is_canceled() {
                return Err(PlatformError::Canceled(
                    "model adoption canceled".to_owned(),
                ));
            }

            let installed_meta = serde_json::json!({
                "key": model_key,
                "artifacts": artifacts,
            });
            fs::write(
                stage_dir.join(MODEL_INSTALLED_FILE),
                serde_json::to_string_pretty(&installed_meta).map_err(|e| {
                    PlatformError::Component(format!("failed serializing installed.json: {e}"))
                })?,
            )?;

            let final_dir = self.models_root.join(model_key);
            let old_dir = self.models_root.join(format!("{model_key}.old"));
            if old_dir.exists() {
                let _ = fs::remove_dir_all(&old_dir);
            }
            let had_existing = final_dir.exists();
            if had_existing {
                fs::rename(&final_dir, &old_dir)?;
            }
            if let Err(err) = fs::rename(&stage_dir, &final_dir) {
                if had_existing && old_dir.exists() && !final_dir.exists() {
                    let _ = fs::rename(&old_dir, &final_dir);
                }
                return Err(PlatformError::Io(err));
            }
            if had_existing {
                let _ = fs::remove_dir_all(&old_dir);
            }
            Ok(())
        })();

        if result.is_err() {
            let _ = fs::remove_dir_all(&stage_dir);
        }
        result
    }
}

fn has_native_runtime_library(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if (lower.contains("nemo") || lower.contains("onnxruntime") || lower.contains("ggml"))
                && (lower.ends_with(".dll") || lower.ends_with(".so") || lower.ends_with(".dylib"))
            {
                return true;
            }
        } else if path.is_dir() {
            let dir_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if matches!(dir_name.as_str(), "bin" | "runtime" | "native")
                && has_native_runtime_library(&path)
            {
                return true;
            }
        }
    }
    false
}

fn copy_or_link_runtime_tree(
    root: &Path,
    current: &Path,
    dest_root: &Path,
    force_copy: bool,
    cancel: &CancelToken,
) -> PlatformResult<()> {
    for entry in fs::read_dir(current)? {
        if cancel.is_canceled() {
            return Err(PlatformError::Canceled(
                "runtime adoption canceled".to_owned(),
            ));
        }
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| PlatformError::Component(format!("path strip error: {e}")))?;

        // Skip source manifest/sentinel and all embedded Python runtime files.
        if rel == Path::new(COMPONENT_MANIFEST_FILE)
            || rel == Path::new(INSTALLED_SENTINEL)
            || is_python_runtime_path(rel)
        {
            continue;
        }

        let dest = dest_root.join(rel);
        if meta.is_dir() {
            fs::create_dir_all(&dest)?;
            copy_or_link_runtime_tree(root, &path, dest_root, force_copy, cancel)?;
        } else if meta.is_file() {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            link_or_copy_file(&path, &dest, force_copy, cancel)?;
        }
    }
    Ok(())
}

fn link_or_copy_file(
    from: &Path,
    to: &Path,
    force_copy: bool,
    cancel: &CancelToken,
) -> PlatformResult<()> {
    if cancel.is_canceled() {
        return Err(PlatformError::Canceled("file adoption canceled".to_owned()));
    }
    if !force_copy && fs::hard_link(from, to).is_ok() {
        return Ok(());
    }

    // Fallback to chunked cancelable copy (cross-volume or unsupported FS).
    let mut src = File::open(from)?;
    let mut dst = File::create(to)?;
    let mut buf = [0u8; IO_CHUNK_BYTES];
    loop {
        if cancel.is_canceled() {
            drop(dst);
            let _ = fs::remove_file(to);
            return Err(PlatformError::Canceled("file copy canceled".to_owned()));
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
    }
    dst.flush()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Deterministic Fake HTTP Transfer (for tests)
// ---------------------------------------------------------------------------

type RecordedRequests = Arc<Mutex<Vec<(String, Option<u64>)>>>;

/// Scripted HTTP response behavior for [`FakeHttpTransfer`].
#[derive(Debug, Clone)]
pub struct FakeHttpTransfer {
    payloads: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    /// Optional cap on bytes delivered per request to test resume across interrupted transfers.
    max_bytes_per_response: Arc<Mutex<Option<usize>>>,
    /// Optional cancel trigger fired after `N` bytes are read.
    cancel_after_bytes: Arc<Mutex<Option<(usize, CancelToken)>>>,
    requests: RecordedRequests,
}

impl Default for FakeHttpTransfer {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeHttpTransfer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            payloads: Arc::new(Mutex::new(BTreeMap::new())),
            max_bytes_per_response: Arc::new(Mutex::new(None)),
            cancel_after_bytes: Arc::new(Mutex::new(None)),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn add_payload(&self, url: impl Into<String>, bytes: Vec<u8>) {
        self.payloads
            .lock()
            .expect("fake transfer payloads lock")
            .insert(url.into(), bytes);
    }

    pub fn set_max_bytes_per_response(&self, cap: Option<usize>) {
        *self
            .max_bytes_per_response
            .lock()
            .expect("fake transfer cap lock") = cap;
    }

    pub fn set_cancel_after_bytes(&self, limit: usize, token: CancelToken) {
        *self
            .cancel_after_bytes
            .lock()
            .expect("fake transfer cancel lock") = Some((limit, token));
    }

    #[must_use]
    pub fn requests(&self) -> Vec<(String, Option<u64>)> {
        self.requests
            .lock()
            .expect("fake transfer requests lock")
            .clone()
    }
}

struct ChunkedCancelingReader {
    data: Vec<u8>,
    pos: usize,
    chunk_step: usize,
    cancel_trigger: Option<(usize, CancelToken)>,
}

impl Read for ChunkedCancelingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let max_take = buf
            .len()
            .min(self.chunk_step)
            .min(self.data.len() - self.pos);
        buf[..max_take].copy_from_slice(&self.data[self.pos..self.pos + max_take]);
        self.pos += max_take;
        if let Some((limit, ref token)) = self.cancel_trigger
            && self.pos >= limit
        {
            token.cancel();
        }
        Ok(max_take)
    }
}

impl HttpTransfer for FakeHttpTransfer {
    fn get_range(&self, url: &str, range_start: Option<u64>) -> PlatformResult<HttpRangeResponse> {
        self.requests
            .lock()
            .expect("fake transfer requests lock")
            .push((url.to_owned(), range_start));

        let payload = self
            .payloads
            .lock()
            .expect("fake transfer payloads lock")
            .get(url)
            .cloned();
        let Some(full) = payload else {
            return Ok(HttpRangeResponse {
                status: 404,
                content_length: Some(0),
                content_range: None,
                body: Box::new(io::Cursor::new(Vec::<u8>::new())),
            });
        };

        let total = full.len() as u64;
        let start = range_start.unwrap_or(0);
        if start >= total {
            return Ok(HttpRangeResponse {
                status: 416,
                content_length: Some(0),
                content_range: None,
                body: Box::new(io::Cursor::new(Vec::<u8>::new())),
            });
        }

        let mut slice = full[start as usize..].to_vec();
        if let Some(cap) = *self
            .max_bytes_per_response
            .lock()
            .expect("fake transfer cap lock")
            && slice.len() > cap
        {
            slice.truncate(cap);
        }

        let trigger = self
            .cancel_after_bytes
            .lock()
            .expect("fake transfer cancel lock")
            .clone();

        let (status, content_range) = if range_start.is_some() {
            (206, Some(format!("bytes {start}-{}/{total}", total - 1)))
        } else {
            (200, None)
        };

        Ok(HttpRangeResponse {
            status,
            content_length: Some(total - start),
            content_range,
            body: Box::new(ChunkedCancelingReader {
                data: slice,
                pos: 0,
                chunk_step: 1024,
                cancel_trigger: trigger,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn make_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, opts).expect("start zip file");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn resumable_verified_download_recovers_after_partial_transfer_and_rejects_corrupt_digest() {
        let tmp = TempDir::new().expect("tempdir");
        let dest = tmp.path().join("runtime.zip");
        let payload: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let sha = sha256_bytes_hex(&payload);
        let url = "https://example.invalid/runtime.zip";

        let transfer = FakeHttpTransfer::new();
        transfer.add_payload(url, payload.clone());
        // First request truncates at 4096 bytes.
        transfer.set_max_bytes_per_response(Some(4096));

        let downloader = VerifiedDownloader::new(&transfer);
        let cancel = CancelToken::new();
        let err = downloader.download_file(
            url,
            &dest,
            payload.len() as u64,
            &sha,
            &cancel,
            &DownloadOptions::default(),
            |_, _, _| {},
        );
        assert!(err.is_err());
        assert!(!dest.exists());
        assert_eq!(fs::metadata(part_path_for(&dest)).unwrap().len(), 4096);

        // Second request resumes from byte 4096 with Range header and completes.
        transfer.set_max_bytes_per_response(None);
        downloader
            .download_file(
                url,
                &dest,
                payload.len() as u64,
                &sha,
                &cancel,
                &DownloadOptions::default(),
                |_, _, _| {},
            )
            .expect("resume download");
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(!part_path_for(&dest).exists());
        assert_eq!(
            transfer.requests(),
            vec![(url.to_owned(), None), (url.to_owned(), Some(4096))]
        );

        // Corrupted digest discards partial.
        let dest_bad = tmp.path().join("bad.zip");
        let bad_sha = "f".repeat(64);
        let err = downloader.download_file(
            url,
            &dest_bad,
            payload.len() as u64,
            &bad_sha,
            &cancel,
            &DownloadOptions::default(),
            |_, _, _| {},
        );
        assert!(err.is_err());
        assert!(!dest_bad.exists());
        assert!(!part_path_for(&dest_bad).exists());
    }

    #[test]
    fn download_cancel_cleans_up_partial_staging_per_a03_quit_aborts_http() {
        let tmp = TempDir::new().expect("tempdir");
        let dest = tmp.path().join("canceled.zip");
        let payload = vec![0x42u8; 8192];
        let sha = sha256_bytes_hex(&payload);
        let url = "https://example.invalid/canceled.zip";

        let cancel = CancelToken::new();
        let transfer = FakeHttpTransfer::new();
        transfer.add_payload(url, payload.clone());
        transfer.set_cancel_after_bytes(2048, cancel.clone());

        let downloader = VerifiedDownloader::new(&transfer);
        let res = downloader.download_file(
            url,
            &dest,
            payload.len() as u64,
            &sha,
            &cancel,
            &DownloadOptions::default(),
            |_, _, _| {},
        );
        assert!(matches!(res, Err(PlatformError::Canceled(_))));
        assert!(!dest.exists());
        assert!(!part_path_for(&dest).exists());
    }

    #[test]
    fn runtime_tar_strips_wrapper_and_confines_aliases() {
        for target in ["asr.so.1", "../outside", "asr.so"] {
            let tmp = TempDir::new().unwrap();
            let path = tmp.path().join("release.tar.gz");
            let encoder = flate2::write::GzEncoder::new(
                File::create(&path).unwrap(),
                flate2::Compression::fast(),
            );
            let mut builder = tar::Builder::new(encoder);
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(3);
            builder
                .append_data(&mut header, "nemo-speech-test/lib/asr.so.1", &b"abc"[..])
                .unwrap();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            builder
                .append_link(&mut header, "nemo-speech-test/lib/asr.so", target)
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
            let out = tmp.path().join("dest");
            let result = extract_runtime_tar(&path, &out, &CancelToken::new());
            if target == "asr.so.1" {
                result.unwrap();
                assert_eq!(fs::read(out.join("lib/asr.so")).unwrap(), b"abc");
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    #[ignore = "requires the pinned transcribe.cpp Linux archive"]
    fn unified_runtime_install() {
        let path = PathBuf::from(std::env::var_os("OW_UNIFIED_ARCHIVE").unwrap());
        let tmp = TempDir::new().unwrap();
        let out = tmp.path().join("dest");
        extract_runtime_tar(&path, &out, &CancelToken::new()).unwrap();
        assert!(out.join("libtranscribe.so").is_file());
        assert!(out.join("libggml-base.so").is_file());
    }

    #[test]
    #[ignore = "requires the pinned NVIDIA Linux CPU archive"]
    fn pinned_linux_runtime_install() {
        let path = PathBuf::from(std::env::var_os("OW_NEMO_ARCHIVE").unwrap());
        let tmp = TempDir::new().unwrap();
        let out = tmp.path().join("dest");
        extract_runtime_tar(&path, &out, &CancelToken::new()).unwrap();
        assert!(out.join("lib/libnemo_speech_asr_c.so").is_file());
        assert!(out.join("lib/libggml-base.so").is_file());
    }

    #[test]
    fn zip_extraction_rejects_zip_slip_and_reserved_names() {
        let tmp = TempDir::new().expect("tempdir");
        let bad_zip = tmp.path().join("slip.zip");
        fs::write(&bad_zip, make_zip_bytes(&[("../evil.dll", b"boom")])).unwrap();
        let cancel = CancelToken::new();
        let err = extract_zip_safely(&bad_zip, &tmp.path().join("out"), &cancel);
        assert!(err.is_err());

        assert!(validate_archive_member_path("bin/CON.dll").is_err());
        assert!(validate_archive_member_path("bin/nemo_speech.dll").is_ok());
    }

    #[test]
    fn cancel_runtime_download_is_independent_cleans_up_and_obeys_shutdown() {
        let tmp = TempDir::new().unwrap();
        let store = ComponentStore::new(tmp.path(), ComponentLeases::new());
        let shutdown = CancelToken::new();
        let first = store.begin_runtime_download("one", &shutdown).unwrap();
        let second = store.begin_runtime_download("two", &shutdown).unwrap();
        assert!(store.begin_runtime_download("one", &shutdown).is_none());
        assert!(store.runtime_downloading("one"));
        let zip = make_zip_bytes(&[("file", b"runtime")]);
        let manifest = ComponentManifest {
            component_id: "one".into(),
            component_api: 1,
            platform: "test".into(),
            version: "1".into(),
            archive_sha256: None,
        };
        let url = "https://example.invalid/runtime.zip";
        let transfer = FakeHttpTransfer::new();
        transfer.add_payload(url, zip.clone());
        let result = store.install_from_archive(
            &transfer,
            &manifest,
            url,
            "runtime.zip",
            zip.len() as u64,
            &sha256_bytes_hex(&zip),
            first.token(),
            |_, _, _| {
                assert!(store.clone().cancel_runtime_download("one"));
            },
        );
        assert!(matches!(result, Err(PlatformError::Canceled(_))));
        assert!(!store.is_installed("one"));
        assert!(first.token().is_canceled());
        assert!(!second.token().is_canceled());
        assert!(!shutdown.is_canceled());
        drop(first);
        assert!(!store.cancel_runtime_download("one"));
        assert!(!store.runtime_downloading("one"));
        let retry = store.begin_runtime_download("one", &shutdown).unwrap();
        assert!(!retry.token().is_canceled());
        shutdown.cancel();
        assert!(retry.token().is_canceled());
        assert!(second.token().is_canceled());
    }

    #[test]
    fn staged_component_update_and_removal_settle_on_next_startup() {
        let tmp = TempDir::new().expect("tempdir");
        let leases = ComponentLeases::new();
        let store = ComponentStore::new(tmp.path().join("components"), leases.clone());
        let cancel = CancelToken::new();

        // Install v1 while NOT loaded -> applied immediately.
        let v1_zip = make_zip_bytes(&[("nemo_speech.dll", b"v1-binary")]);
        let v1_sha = sha256_bytes_hex(&v1_zip);
        let transfer = FakeHttpTransfer::new();
        transfer.add_payload("https://example.invalid/v1.zip", v1_zip.clone());

        let m1 = ComponentManifest {
            component_id: "asr-nvidia-cpu".to_owned(),
            version: "0.1.0".to_owned(),
            platform: "win_amd64".to_owned(),
            component_api: 1,
            archive_sha256: Some(v1_sha.clone()),
        };
        let outcome = store
            .install_from_archive(
                &transfer,
                &m1,
                "https://example.invalid/v1.zip",
                "v1.zip",
                v1_zip.len() as u64,
                &v1_sha,
                &cancel,
                |_, _, _| {},
            )
            .expect("install v1");
        assert_eq!(outcome, ChangeOutcome::Done);
        assert!(store.is_installed("asr-nvidia-cpu"));
        assert_eq!(store.staged_change("asr-nvidia-cpu"), StagedChange::None);

        // Lease (load) the runtime in-process.
        let lease = leases.acquire("asr-nvidia-cpu");

        // Update to v2 while loaded -> staged for next restart!
        let v2_zip = make_zip_bytes(&[("nemo_speech.dll", b"v2-binary")]);
        let v2_sha = sha256_bytes_hex(&v2_zip);
        transfer.add_payload("https://example.invalid/v2.zip", v2_zip.clone());
        let m2 = ComponentManifest {
            component_id: "asr-nvidia-cpu".to_owned(),
            version: "0.2.0".to_owned(),
            platform: "win_amd64".to_owned(),
            component_api: 1,
            archive_sha256: Some(v2_sha.clone()),
        };
        let outcome = store
            .install_from_archive(
                &transfer,
                &m2,
                "https://example.invalid/v2.zip",
                "v2.zip",
                v2_zip.len() as u64,
                &v2_sha,
                &cancel,
                |_, _, _| {},
            )
            .expect("stage v2");
        assert_eq!(outcome, ChangeOutcome::StagedForRestart);
        assert_eq!(store.staged_change("asr-nvidia-cpu"), StagedChange::Install);
        assert_eq!(
            describe_staged_change(StagedChange::Install),
            Some("Restart RustyWhisper to finish installing the component.")
        );
        // Active runtime stays v1 until restart.
        assert_eq!(
            fs::read(
                store
                    .component_dir("asr-nvidia-cpu")
                    .join("nemo_speech.dll")
            )
            .unwrap(),
            b"v1-binary"
        );

        // Simulate next startup (no lease held yet): settle_staged_changes applies v2.
        drop(lease);
        let settled = store.settle_staged_changes().expect("settle v2");
        assert_eq!(settled, vec!["asr-nvidia-cpu".to_owned()]);
        assert_eq!(store.staged_change("asr-nvidia-cpu"), StagedChange::None);
        assert_eq!(
            fs::read(
                store
                    .component_dir("asr-nvidia-cpu")
                    .join("nemo_speech.dll")
            )
            .unwrap(),
            b"v2-binary"
        );

        // Stage removal while loaded -> settles on next startup.
        let lease2 = leases.acquire("asr-nvidia-cpu");
        let rm_outcome = store.uninstall("asr-nvidia-cpu").expect("stage removal");
        assert_eq!(rm_outcome, ChangeOutcome::StagedForRestart);
        assert_eq!(store.staged_change("asr-nvidia-cpu"), StagedChange::Removal);
        assert_eq!(
            describe_staged_change(StagedChange::Removal),
            Some("Restart RustyWhisper to finish removing the component.")
        );
        assert!(store.is_installed("asr-nvidia-cpu"));

        drop(lease2);
        let settled_rm = store.settle_staged_changes().expect("settle removal");
        assert_eq!(settled_rm, vec!["asr-nvidia-cpu".to_owned()]);
        assert!(!store.is_installed("asr-nvidia-cpu"));
    }

    #[test]
    fn prune_orphans_restores_complete_old_tree_when_active_is_missing() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ComponentStore::new(tmp.path().join("components"), ComponentLeases::new());

        let old_dir = store.root().join("asr-nvidia-cpu.old");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("nemo_speech.dll"), b"good").unwrap();
        fs::write(old_dir.join(INSTALLED_SENTINEL), b"0.1.0").unwrap();
        fs::create_dir_all(store.staging_dir().join("leftover")).unwrap();

        store.prune_orphans().expect("prune orphans");
        assert!(store.is_installed("asr-nvidia-cpu"));
        assert!(!old_dir.exists());
        assert!(!store.staging_dir().exists());
    }

    #[test]
    fn hard_link_adoption_skips_python_files_and_cleans_up_on_cancel() {
        let tmp = TempDir::new().expect("tempdir");
        let source_root = tmp.path().join("legacy_openwhisper");
        let target_comps = tmp.path().join("target/components");
        let target_models = tmp.path().join("target/speech-models");

        // Build legacy runtime containing native DLLs + embedded Python files.
        let src_rt = source_root.join("components/asr-nvidia-cpu");
        fs::create_dir_all(src_rt.join("python/Lib")).unwrap();
        fs::create_dir_all(src_rt.join("Scripts")).unwrap();
        fs::write(src_rt.join("nemo_speech.dll"), b"native-nemo-dll").unwrap();
        fs::write(src_rt.join("ggml.dll"), b"native-ggml-dll").unwrap();
        fs::write(src_rt.join("python.exe"), b"python-exe").unwrap();
        fs::write(src_rt.join("python312.dll"), b"python-dll").unwrap();
        fs::write(src_rt.join("python/Lib/site.py"), b"print('hi')").unwrap();
        fs::write(src_rt.join("Scripts/activate.py"), b"# venv").unwrap();
        fs::write(src_rt.join(INSTALLED_SENTINEL), b"0.1.0").unwrap();

        // Build synthetic model folder.
        let src_model = source_root.join("speech-models/parakeet-v3");
        fs::create_dir_all(&src_model).unwrap();
        let gguf_bytes = b"GGUF-synthetic-parakeet-weights";
        let gguf_sha = sha256_bytes_hex(gguf_bytes);
        fs::write(src_model.join("parakeet.gguf"), gguf_bytes).unwrap();

        let store = ComponentStore::new(&target_comps, ComponentLeases::new());
        let adopter = ComponentAdopter::new(store.clone(), &target_models, vec![source_root]);

        // Discover runtime
        let found = adopter.discover();
        assert_eq!(found.components.len(), 1);
        assert_eq!(found.components[0].component_id, "asr-nvidia-cpu");

        // Adopt runtime
        let cancel = CancelToken::new();
        adopter
            .adopt_component_from("asr-nvidia-cpu", &src_rt, "0.1.0", "win_amd64", &cancel)
            .expect("adopt runtime");

        let adopted_rt = store.component_dir("asr-nvidia-cpu");
        assert!(store.is_installed("asr-nvidia-cpu"));
        assert!(adopted_rt.join("nemo_speech.dll").is_file());
        assert!(adopted_rt.join("ggml.dll").is_file());
        // Python files must be excluded!
        assert!(!adopted_rt.join("python.exe").exists());
        assert!(!adopted_rt.join("python312.dll").exists());
        assert!(!adopted_rt.join("python").exists());
        assert!(!adopted_rt.join("Scripts").exists());

        // Adopt model with SHA-256 verification
        let pin = ModelArtifactPin {
            name: "parakeet.gguf".to_owned(),
            sha256: gguf_sha,
            size_bytes: gguf_bytes.len() as u64,
        };
        adopter
            .adopt_model_from(
                "parakeet-v3",
                &src_model,
                std::slice::from_ref(&pin),
                &cancel,
            )
            .expect("adopt model");
        assert!(adopter.is_model_installed("parakeet-v3"));
        assert_eq!(
            fs::read(target_models.join("parakeet-v3/parakeet.gguf")).unwrap(),
            gguf_bytes
        );

        // Cancel during model adoption leaves nothing half-adopted!
        let canceled = CancelToken::new();
        canceled.cancel();
        let res = adopter.adopt_model_from(
            "orukeet-v0.1",
            &src_model,
            std::slice::from_ref(&pin),
            &canceled,
        );
        assert!(matches!(res, Err(PlatformError::Canceled(_))));
        assert!(!adopter.is_model_installed("orukeet-v0.1"));
        assert!(!target_models.join("orukeet-v0.1").exists());
    }

    fn build_tar_header(name: &str, typeflag: u8, size: u64) -> [u8; 512] {
        let mut h = [0u8; 512];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(100);
        h[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
        h[100..108].copy_from_slice(b"0000644\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{size:011o}\0");
        h[124..136].copy_from_slice(size_oct.as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].copy_from_slice(b"        ");
        h[156] = typeflag;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(chk.as_bytes());
        h
    }

    fn build_tar_gz_bytes(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let mut tar_raw = Vec::new();
        for &(name, typeflag, payload) in entries {
            tar_raw.extend_from_slice(&build_tar_header(name, typeflag, payload.len() as u64));
            tar_raw.extend_from_slice(payload);
            let rem = payload.len() % 512;
            if rem != 0 {
                tar_raw.resize(tar_raw.len() + (512 - rem), 0);
            }
        }
        // Two 512-byte zero blocks terminate a tar archive.
        tar_raw.resize(tar_raw.len() + 1024, 0);

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar_raw).expect("gzip encode");
        encoder.finish().expect("finish gzip")
    }

    fn pax_record(key: &str, val: &str) -> Vec<u8> {
        let body = format!(" {key}={val}\n");
        let mut len = body.len() + 1;
        loop {
            let s = format!("{len}{body}");
            if s.len() == len {
                return s.into_bytes();
            }
            len = s.len();
        }
    }

    #[test]
    fn tar_gz_extraction_installs_regular_and_pax_entries_and_rejects_unsafe_types() {
        let tmp = TempDir::new().expect("tempdir");
        let cancel = CancelToken::new();

        // 1. Valid archive with directory, regular file, `./` prefix, and PAX long path.
        let long_path = format!(
            "transcribe-native/{}/libtranscribe.so",
            "nested_segment_".repeat(8)
        );
        let pax_payload = pax_record("path", &long_path);
        let tgz_bytes = build_tar_gz_bytes(&[
            ("./", b'5', b""),
            ("./bin/", b'5', b""),
            ("./bin/runtime.so", b'0', b"ELF_STUB_DATA"),
            ("PaxHeader", b'x', &pax_payload),
            ("truncated_ustar_name", b'0', b"PAX_PAYLOAD"),
        ]);

        let url = "https://example.test/transcribe-native-0.4.1.tar.gz";
        let sha = sha256_bytes_hex(&tgz_bytes);
        let transfer = FakeHttpTransfer::new();
        transfer.add_payload(url, tgz_bytes.clone());

        let store = ComponentStore::new(tmp.path().join("components"), ComponentLeases::new());
        let manifest = ComponentManifest {
            component_id: "asr-transcribe-cpp".to_owned(),
            version: "0.4.1".to_owned(),
            platform: "linux_x86_64".to_owned(),
            component_api: 1,
            archive_sha256: Some(sha.clone()),
        };
        let outcome = store
            .install_from_archive(
                &transfer,
                &manifest,
                url,
                "transcribe-native-0.4.1.tar.gz",
                tgz_bytes.len() as u64,
                &sha,
                &cancel,
                |_, _, _| {},
            )
            .expect("install .tar.gz component");
        assert_eq!(outcome, ChangeOutcome::Done);
        let comp_dir = store.component_dir("asr-transcribe-cpp");
        assert_eq!(
            fs::read(comp_dir.join("bin/runtime.so")).unwrap(),
            b"ELF_STUB_DATA"
        );
        assert_eq!(fs::read(comp_dir.join(&long_path)).unwrap(), b"PAX_PAYLOAD");

        // 2. Reject path traversal, symlinks, hardlinks, device nodes, and case-insensitive dupes.
        type TarEntry<'a> = (&'a str, u8, &'a [u8]);
        let bad_cases: &[(&str, Vec<TarEntry<'_>>)] = &[
            ("traversal", vec![("../escape.txt", b'0', b"bad")]),
            ("symlink", vec![("bin/link.so", b'2', b"")]),
            ("hardlink", vec![("bin/hard.so", b'1', b"")]),
            ("char_dev", vec![("bin/null", b'3', b"")]),
            (
                "ci_dupe",
                vec![("bin/Lib.so", b'0', b"a"), ("bin/lib.so", b'0', b"b")],
            ),
        ];
        for (label, entries) in bad_cases {
            let bad_path = tmp.path().join(format!("bad_{label}.tgz"));
            fs::write(&bad_path, build_tar_gz_bytes(entries)).expect("write bad tgz");
            let err =
                extract_tar_gz_safely(&bad_path, &tmp.path().join(format!("out_{label}")), &cancel)
                    .expect_err("unsafe tar.gz must fail");
            assert!(
                matches!(err, PlatformError::Component(_)),
                "expected Component error for {label}, got {err:?}"
            );
        }
    }
}
