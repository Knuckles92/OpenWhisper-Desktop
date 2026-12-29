//! Platform credential store abstraction, in-memory fake, Windows Credential Manager,
//! Linux Secret Service (`secret-tool` + `<data_dir>/.env` fallback), and macOS Keychain
//! (`security` CLI) implementations matching OpenWhisper / `python-keyring` naming
//! (ARCHITECTURE.md amendment 11).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::command::{CommandOptions, CommandRunError, CommandRunner, SystemCommandRunner};
use crate::error::{PlatformError, PlatformResult};

/// Default OpenWhisper credential service name (`services/credentials.py:SERVICE_NAME`).
pub const DEFAULT_SERVICE_NAME: &str = "OpenWhisper";

/// Default timeout for non-interactive Linux Secret Service lookups (A10-30).
pub const SECRET_SERVICE_TIMEOUT: Duration = Duration::from_secs(4);

/// Extended timeout for Linux Secret Service writes that may display an unlock prompt (A10-30).
pub const SECRET_SERVICE_PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

/// User-facing status reason when the Linux keyring stops responding (A10-30).
pub const KEYRING_NO_RESPONSE: &str =
    "The system keyring did not respond. Saved API keys are unavailable.";

/// Win32 `CRED_PERSIST_ENTERPRISE` constant (3).
pub const CRED_PERSIST_ENTERPRISE: u32 = 3;

/// Comment written to Windows Credential Manager entries for `python-keyring` compatibility.
pub const KEYRING_COMMENT: &str = "Stored using python-keyring";

/// Availability status of a credential store backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub available: bool,
    pub backend_name: String,
    pub reason: String,
}

/// Abstract OS credential store.
pub trait CredentialStore: Send + Sync {
    /// Allow an explicit user retry after the credential service timed out.
    fn retry_access(&self) {}

    /// Probes backend availability without reading or exposing secrets.
    fn status(&self) -> CredentialStatus;

    /// Reads the secret stored under `(service, name)`, returning `Ok(None)` if absent.
    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>>;

    /// Stores or updates a secret under `(service, name)`.
    fn set(&self, service: &str, name: &str, value: &str) -> PlatformResult<()>;

    /// Removes the secret stored under `(service, name)`.
    /// Returns `Ok(true)` if an entry was removed, `Ok(false)` if none existed.
    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool>;

    /// Returns whether a non-empty credential exists under `(service, name)`.
    fn has(&self, service: &str, name: &str) -> PlatformResult<bool> {
        Ok(self.get(service, name)?.is_some())
    }
}

/// Validates a service or credential name so it cannot truncate a NUL-terminated OS string.
fn validate_target_part(label: &str, value: &str) -> PlatformResult<()> {
    if value.contains('\0') {
        return Err(PlatformError::InvalidInput(format!(
            "{label} contains an embedded NUL character"
        )));
    }
    Ok(())
}

/// Formats `python-keyring`'s compound target name `<username>@<service>`.
/// A missing `UserName` formats as `"None@<service>"` to match Python `f"{username}@{service}"`.
#[must_use]
pub fn wincred_compound_name(user_name: Option<&str>, service: &str) -> String {
    let user = user_name.unwrap_or("None");
    format!("{user}@{service}")
}

/// Encodes a UTF-8 string into UTF-16LE bytes without a NUL terminator.
#[must_use]
pub fn encode_utf16le(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Decodes a Windows Credential Manager blob following `python-keyring` rules:
/// 1. Attempts UTF-16 (honoring LE/BE BOM if present, defaulting to UTF-16LE).
/// 2. Falls back to UTF-8 if valid UTF-8 (with a warning log).
/// 3. Fails with `PlatformError::DecodeError` otherwise.
pub fn decode_wincred_blob(bytes: &[u8]) -> PlatformResult<String> {
    if let Some(decoded) = try_decode_utf16(bytes) {
        return Ok(decoded);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            warn!("Retrieved a UTF-8 encoded credential; credentials are written in UTF-16LE");
            Ok(text.to_owned())
        }
        Err(err) => Err(PlatformError::DecodeError(format!(
            "blob is neither valid UTF-16 nor valid UTF-8: {err}"
        ))),
    }
}

fn try_decode_utf16(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let (big_endian, payload) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (false, rest),
        [0xFE, 0xFF, rest @ ..] => (true, rest),
        _ => (false, bytes),
    };
    let (chunks, _) = payload.as_chunks::<2>();
    let units = chunks.iter().map(|pair| {
        if big_endian {
            u16::from_be_bytes(*pair)
        } else {
            u16::from_le_bytes(*pair)
        }
    });
    let mut out = String::with_capacity(payload.len() / 2);
    for result in char::decode_utf16(units) {
        out.push(result.ok()?);
    }
    Some(out)
}

/// Raw entry returned by a Windows Credential Manager backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawWinCredEntry {
    pub user_name: Option<String>,
    pub blob: Vec<u8>,
    pub persist: u32,
}

/// Low-level seam over Win32 `CredReadW` / `CredWriteW` / `CredDeleteW` so the
/// amendment 11 naming and migration state machine can be unit-tested without touching the OS.
pub trait RawWinCredApi: Send + Sync {
    fn read(&self, target: &str) -> PlatformResult<Option<RawWinCredEntry>>;
    fn write(
        &self,
        target: &str,
        user_name: Option<&str>,
        blob: &[u8],
        comment: &str,
        persist: u32,
    ) -> PlatformResult<()>;
    fn delete(&self, target: &str) -> PlatformResult<bool>;
}

/// Windows Credential Manager store implementing ARCHITECTURE.md amendment 11:
/// - Reads `<service>` first when `UserName` matches; otherwise falls back to `<name>@<service>`.
/// - Writes the newest key at `<service>` after migrating any prior holder at `<service>` to
///   `<its UserName>@<service>`.
/// - Encodes blobs as UTF-16LE with `CRED_PERSIST_ENTERPRISE`.
#[derive(Debug)]
pub struct WinCredStore<A: RawWinCredApi> {
    api: A,
}

impl<A: RawWinCredApi> WinCredStore<A> {
    #[must_use]
    pub fn new(api: A) -> Self {
        Self { api }
    }

    /// Exposes the underlying raw API (primarily useful for assertions in tests).
    #[must_use]
    pub fn api(&self) -> &A {
        &self.api
    }
}

impl<A: RawWinCredApi> CredentialStore for WinCredStore<A> {
    fn status(&self) -> CredentialStatus {
        CredentialStatus {
            available: true,
            backend_name: "Windows Credential Manager".to_owned(),
            reason: String::new(),
        }
    }

    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        let mut stored = self.api.read(service)?;
        let matches_primary = match &stored {
            Some(entry) => name.is_empty() || entry.user_name.as_deref() == Some(name),
            None => false,
        };
        if !matches_primary {
            let compound = wincred_compound_name(Some(name), service);
            stored = self.api.read(&compound)?;
        }
        match stored {
            Some(entry) => {
                let text = decode_wincred_blob(&entry.blob)?;
                if text.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(text))
                }
            }
            None => Ok(None),
        }
    }

    fn set(&self, service: &str, name: &str, value: &str) -> PlatformResult<()> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        if let Some(existing) = self.api.read(service)? {
            // Preserve the prior holder under its compound target `<its UserName>@<service>`.
            let decoded_existing = decode_wincred_blob(&existing.blob)?;
            let mut migrated_blob = encode_utf16le(&decoded_existing);
            let compound = wincred_compound_name(existing.user_name.as_deref(), service);
            let result = self.api.write(
                &compound,
                existing.user_name.as_deref(),
                &migrated_blob,
                KEYRING_COMMENT,
                CRED_PERSIST_ENTERPRISE,
            );
            migrated_blob.fill(0);
            result?;
        }

        let mut blob = encode_utf16le(value);
        let result = self.api.write(
            service,
            Some(name),
            &blob,
            KEYRING_COMMENT,
            CRED_PERSIST_ENTERPRISE,
        );
        blob.fill(0);
        result
    }

    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        let compound = wincred_compound_name(Some(name), service);
        let mut deleted = false;
        for target in [service, compound.as_str()] {
            if let Some(existing) = self.api.read(target)?
                && existing.user_name.as_deref() == Some(name)
                && self.api.delete(target)?
            {
                deleted = true;
            }
        }
        Ok(deleted)
    }
}

/// In-memory fake implementation of [`CredentialStore`] for unit tests.
#[derive(Debug, Default)]
pub struct MemoryCredentialStore {
    inner: Mutex<MemoryCredentialState>,
}

#[derive(Debug)]
struct MemoryCredentialState {
    entries: HashMap<(String, String), String>,
    available: bool,
    unavailable_reason: String,
    fail_next_read: Option<String>,
    fail_next_write: Option<String>,
}

impl Default for MemoryCredentialState {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            available: true,
            unavailable_reason: String::new(),
            fail_next_read: None,
            fail_next_write: None,
        }
    }
}

impl MemoryCredentialStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks this fake store as unavailable with the given reason.
    pub fn set_unavailable(&self, reason: impl Into<String>) {
        let mut guard = self.inner.lock().expect("lock memory credential store");
        guard.available = false;
        guard.unavailable_reason = reason.into();
    }

    /// Marks this fake store as available again.
    pub fn set_available(&self) {
        let mut guard = self.inner.lock().expect("lock memory credential store");
        guard.available = true;
        guard.unavailable_reason.clear();
    }

    /// Injects a one-shot error on the next `get()` call.
    pub fn fail_next_read(&self, message: impl Into<String>) {
        let mut guard = self.inner.lock().expect("lock memory credential store");
        guard.fail_next_read = Some(message.into());
    }

    /// Injects a one-shot error on the next `set()` call.
    pub fn fail_next_write(&self, message: impl Into<String>) {
        let mut guard = self.inner.lock().expect("lock memory credential store");
        guard.fail_next_write = Some(message.into());
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn status(&self) -> CredentialStatus {
        let guard = self.inner.lock().expect("lock memory credential store");
        CredentialStatus {
            available: guard.available,
            backend_name: "MemoryCredentialStore".to_owned(),
            reason: guard.unavailable_reason.clone(),
        }
    }

    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        let mut guard = self.inner.lock().expect("lock memory credential store");
        if let Some(msg) = guard.fail_next_read.take() {
            return Err(PlatformError::OsError {
                operation: "memory_get",
                code: None,
                message: msg,
            });
        }
        if !guard.available {
            return Err(PlatformError::Unavailable(guard.unavailable_reason.clone()));
        }
        let value = guard
            .entries
            .get(&(service.to_owned(), name.to_owned()))
            .cloned()
            .filter(|v| !v.is_empty());
        Ok(value)
    }

    fn set(&self, service: &str, name: &str, value: &str) -> PlatformResult<()> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        let mut guard = self.inner.lock().expect("lock memory credential store");
        if let Some(msg) = guard.fail_next_write.take() {
            return Err(PlatformError::OsError {
                operation: "memory_set",
                code: None,
                message: msg,
            });
        }
        if !guard.available {
            return Err(PlatformError::Unavailable(guard.unavailable_reason.clone()));
        }
        guard
            .entries
            .insert((service.to_owned(), name.to_owned()), value.to_owned());
        Ok(())
    }

    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        let mut guard = self.inner.lock().expect("lock memory credential store");
        if !guard.available {
            return Err(PlatformError::Unavailable(guard.unavailable_reason.clone()));
        }
        Ok(guard
            .entries
            .remove(&(service.to_owned(), name.to_owned()))
            .is_some())
    }
}

/// Portable stub credential store for platforms without a native backend yet.
#[derive(Debug, Default, Clone)]
pub struct StubCredentialStore {
    reason: String,
}

impl StubCredentialStore {
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl CredentialStore for StubCredentialStore {
    fn status(&self) -> CredentialStatus {
        CredentialStatus {
            available: false,
            backend_name: format!("{} credential stub", std::env::consts::OS),
            reason: if self.reason.is_empty() {
                "No native credential store backend is configured for this platform.".to_owned()
            } else {
                self.reason.clone()
            },
        }
    }

    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        Ok(None)
    }

    fn set(&self, service: &str, name: &str, _value: &str) -> PlatformResult<()> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        Err(PlatformError::Unavailable(self.status().reason))
    }

    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        Err(PlatformError::Unavailable(self.status().reason))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    use super::{RawWinCredApi, RawWinCredEntry};
    use crate::error::{PlatformError, PlatformResult};

    fn to_wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Reads a NUL-terminated UTF-16 string pointer returned by Win32.
    ///
    /// # Safety
    /// `ptr` must be either null or point to a valid NUL-terminated `u16` buffer.
    // SAFETY: Caller guarantees `ptr` is null or points to a NUL-terminated UTF-16 buffer.
    unsafe fn from_wide_ptr(ptr: *const u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        // SAFETY: Caller guarantees `ptr` is NUL-terminated.
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `ptr` is valid for `len` elements.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf16_lossy(slice))
    }

    fn last_os_error(operation: &'static str) -> PlatformError {
        // SAFETY: `GetLastError` reads thread-local Win32 error state and has no preconditions.
        let code = unsafe { GetLastError() };
        let io_err = std::io::Error::from_raw_os_error(code as i32);
        PlatformError::OsError {
            operation,
            code: Some(code as i32),
            message: io_err.to_string(),
        }
    }

    struct CredGuard(*mut CREDENTIALW);

    impl Drop for CredGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CredReadW` and has not been freed yet.
                unsafe { CredFree(self.0.cast()) };
            }
        }
    }

    /// Real Win32 Credential Manager API implementation.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct SystemWinCredApi;

    impl RawWinCredApi for SystemWinCredApi {
        fn read(&self, target: &str) -> PlatformResult<Option<RawWinCredEntry>> {
            let wide_target = to_wide_nul(target);
            let mut raw: *mut CREDENTIALW = ptr::null_mut();
            // SAFETY: `wide_target` is NUL-terminated and `raw` is a valid out-pointer.
            let ok = unsafe { CredReadW(wide_target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
            if ok == 0 {
                // SAFETY: Reading thread-local Win32 error immediately after failure.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(PlatformError::OsError {
                    operation: "CredReadW",
                    code: Some(code as i32),
                    message: std::io::Error::from_raw_os_error(code as i32).to_string(),
                });
            }
            let guard = CredGuard(raw);
            // SAFETY: `CredReadW` succeeded and returned a valid non-null `CREDENTIALW`.
            let cred = unsafe { &*guard.0 };
            // SAFETY: `cred.UserName` is either null or NUL-terminated UTF-16 from Win32.
            let user_name = unsafe { from_wide_ptr(cred.UserName) };
            let blob = if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0 {
                // SAFETY: `CredentialBlob` is valid for `CredentialBlobSize` bytes while `guard` lives.
                unsafe {
                    std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    )
                    .to_vec()
                }
            } else {
                Vec::new()
            };
            Ok(Some(RawWinCredEntry {
                user_name,
                blob,
                persist: cred.Persist,
            }))
        }

        fn write(
            &self,
            target: &str,
            user_name: Option<&str>,
            blob: &[u8],
            comment: &str,
            persist: u32,
        ) -> PlatformResult<()> {
            let mut wide_target = to_wide_nul(target);
            let mut wide_user = user_name.map(to_wide_nul);
            let mut wide_comment = to_wide_nul(comment);
            let mut blob_buf = blob.to_vec();

            let blob_len = u32::try_from(blob_buf.len()).map_err(|_| {
                PlatformError::InvalidInput("credential blob exceeds u32 length".to_owned())
            })?;

            // SAFETY: Zero-initializing a POD Win32 struct is valid.
            let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
            cred.Type = CRED_TYPE_GENERIC;
            cred.TargetName = wide_target.as_mut_ptr();
            cred.UserName = wide_user.as_mut().map_or(ptr::null_mut(), Vec::as_mut_ptr);
            cred.Comment = wide_comment.as_mut_ptr();
            cred.Persist = persist;
            cred.CredentialBlobSize = blob_len;
            cred.CredentialBlob = if blob_buf.is_empty() {
                ptr::null_mut()
            } else {
                blob_buf.as_mut_ptr()
            };

            // SAFETY: All pointers inside `cred` reference live buffers for the duration of the call.
            let ok = unsafe { CredWriteW(&cred, 0) };

            // Scrub sensitive bytes from our temporary buffer before returning.
            for byte in &mut blob_buf {
                // SAFETY: `byte` is a valid mutable reference to an owned `u8`.
                unsafe { ptr::write_volatile(byte, 0) };
            }

            if ok == 0 {
                return Err(last_os_error("CredWriteW"));
            }
            Ok(())
        }

        fn delete(&self, target: &str) -> PlatformResult<bool> {
            let wide_target = to_wide_nul(target);
            // SAFETY: `wide_target` is NUL-terminated.
            let ok = unsafe { CredDeleteW(wide_target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                // SAFETY: Reading thread-local Win32 error immediately after failure.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(false);
                }
                return Err(PlatformError::OsError {
                    operation: "CredDeleteW",
                    code: Some(code as i32),
                    message: std::io::Error::from_raw_os_error(code as i32).to_string(),
                });
            }
            Ok(true)
        }
    }
}

/// Real Windows Credential Manager store.
#[cfg(windows)]
pub type WindowsCredentialStore = WinCredStore<win32::SystemWinCredApi>;

/// Creates a real Windows Credential Manager store.
#[cfg(windows)]
#[must_use]
pub fn windows_credential_store() -> WindowsCredentialStore {
    WinCredStore::new(win32::SystemWinCredApi)
}

// ---------------------------------------------------------------------------
// Linux Secret Service (`secret-tool`) + `<data_dir>/.env` Fallback
// ---------------------------------------------------------------------------

/// Resolves the per-user `<data_dir>/.env` fallback path strictly from data-dir environment
/// variables (never a source checkout, matching `docs/port/differences.md#a01-no-checkout-data-root`).
fn resolve_linux_dotenv_path(runner: &dyn CommandRunner) -> Option<PathBuf> {
    let non_empty = |key: &str| {
        runner
            .env_var(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    if let Some(dir) = non_empty("OPENWHISPER_DATA_DIR").or_else(|| non_empty("FIORIVOCE_DATA_DIR"))
    {
        return Some(PathBuf::from(dir).join(".env"));
    }
    if let Some(xdg) = non_empty("XDG_DATA_HOME") {
        return Some(PathBuf::from(xdg).join(DEFAULT_SERVICE_NAME).join(".env"));
    }
    if let Some(home) = non_empty("HOME") {
        return Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(DEFAULT_SERVICE_NAME)
                .join(".env"),
        );
    }
    None
}

/// Maximum allowed API key length in Unicode code points (`A10-32`).
pub const MAX_API_KEY_LEN: usize = 512;

/// Minimum API key length before [`mask_key`] reveals the trailing 4 characters (`A10-33`).
pub const MIN_MASK_SUFFIX_LEN: usize = 12;

fn is_py_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001C}'..='\u{001F}')
}

/// Validates and trims a credential variable name (`services/credentials.py::validate_credential_name`).
pub fn validate_credential_name(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.unwrap_or("").trim_matches(is_py_space);
    if trimmed.is_empty() {
        return Err("Credential name is empty".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Validates and trims a user-pasted API key with exact upstream user error copy (`A10-32`).
pub fn validate_api_key(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.unwrap_or("").trim_matches(is_py_space);
    if trimmed.is_empty() {
        return Err("Paste a key first.".to_owned());
    }
    if trimmed.chars().count() > MAX_API_KEY_LEN {
        return Err("That is longer than any API key (512 characters max).".to_owned());
    }
    if !trimmed
        .chars()
        .all(|c| ('\u{0021}'..='\u{007E}').contains(&c))
    {
        return Err(
            "The key contains a space or a character outside plain ASCII. Copy it again from the provider's dashboard."
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

/// Masks an API key as `"••••"` + last 4 characters, or `"••••"` alone when shorter than 12
/// code points (`A10-33`, `services/credentials.py::mask_key`).
#[must_use]
pub fn mask_key(raw: Option<&str>) -> String {
    let Some(key) = raw else {
        return "••••".to_owned();
    };
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < MIN_MASK_SUFFIX_LEN {
        return "••••".to_owned();
    }
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{suffix}")
}

fn dotenv_key_for(service: &str, name: &str) -> String {
    if service.eq_ignore_ascii_case(DEFAULT_SERVICE_NAME) || service.is_empty() {
        name.to_owned()
    } else {
        format!("{service}__{name}")
    }
}

/// Parses a single `.env` assignment line into `(key, value)`.
#[must_use]
pub fn parse_dotenv_line(line: &str) -> Option<(String, String)> {
    let entries = parse_dotenv(line, &BTreeMap::new());
    entries
        .into_iter()
        .next()
        .and_then(|(k, v)| v.map(|val| (k, val)))
}

/// Parses a `.env` document matching `python-dotenv`'s `dotenv_values` semantics:
/// UTF-8 BOM, `export` prefix, single/double-quoted keys & multiline values, double-quoted escapes,
/// inline `#` comments, Unicode `\s` whitespace, and `${VAR}` / `${VAR:-default}` expansion.
#[must_use]
pub fn parse_dotenv(text: &str, env: &BTreeMap<String, String>) -> Vec<(String, Option<String>)> {
    let input = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    // Normalize `\r\n` and bare `\r` to `\n`.
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut order: Vec<String> = Vec::new();
    let mut values: BTreeMap<String, Option<String>> = BTreeMap::new();

    let bytes = normalized.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        // Skip leading whitespace (including blank lines).
        while pos < bytes.len() {
            let ch = normalized[pos..].chars().next().unwrap();
            if is_py_space(ch) {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        if pos >= bytes.len() {
            break;
        }
        // Full-line comment.
        if bytes[pos] == b'#' {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }

        // Optional `export` followed by horizontal whitespace.
        if normalized[pos..].starts_with("export") {
            let after = pos + 6;
            if after < bytes.len() {
                let next_ch = normalized[after..].chars().next().unwrap();
                if is_py_space(next_ch) && next_ch != '\n' {
                    pos = after;
                    while pos < bytes.len() {
                        let ch = normalized[pos..].chars().next().unwrap();
                        if is_py_space(ch) && ch != '\n' {
                            pos += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        // Parse key (either single-quoted or unquoted up to `=` or newline).
        let (key, has_eq) = if pos < bytes.len() && bytes[pos] == b'\'' {
            pos += 1;
            let start = pos;
            let mut found_end = false;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                if bytes[pos] == b'\'' {
                    found_end = true;
                    break;
                }
                pos += 1;
            }
            if !found_end {
                // Unterminated quoted key: skip rest of line.
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                continue;
            }
            let k = normalized[start..pos].to_owned();
            pos += 1; // consume closing '\''
            // Skip horizontal whitespace up to `=` or `\n`.
            while pos < bytes.len() {
                let ch = normalized[pos..].chars().next().unwrap();
                if is_py_space(ch) && ch != '\n' {
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            if pos < bytes.len() && bytes[pos] == b'=' {
                pos += 1;
                (k, true)
            } else {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                (k, false)
            }
        } else {
            let start = pos;
            let mut eq_pos = None;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                if bytes[pos] == b'=' {
                    eq_pos = Some(pos);
                    pos += 1;
                    break;
                }
                pos += 1;
            }
            let raw_key = match eq_pos {
                Some(ep) => &normalized[start..ep],
                None => &normalized[start..pos],
            };
            let k = raw_key.trim_matches(is_py_space).to_owned();
            (k, eq_pos.is_some())
        };

        if key.is_empty() {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }

        if !has_eq {
            if !values.contains_key(&key) {
                order.push(key.clone());
            }
            values.insert(key, None);
            continue;
        }

        // Skip horizontal whitespace after `=`.
        while pos < bytes.len() {
            let ch = normalized[pos..].chars().next().unwrap();
            if is_py_space(ch) && ch != '\n' {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }

        let parsed_val: Option<(String, bool)> = if pos >= bytes.len() || bytes[pos] == b'\n' {
            Some((String::new(), false))
        } else if bytes[pos] == b'"' {
            pos += 1;
            let mut raw = String::new();
            let mut closed = false;
            while pos < bytes.len() {
                let ch = normalized[pos..].chars().next().unwrap();
                pos += ch.len_utf8();
                if ch == '\\' && pos < bytes.len() {
                    let next = normalized[pos..].chars().next().unwrap();
                    pos += next.len_utf8();
                    raw.push('\\');
                    raw.push(next);
                } else if ch == '"' {
                    closed = true;
                    break;
                } else {
                    raw.push(ch);
                }
            }
            if !closed {
                // Unterminated double-quoted string: ignore binding.
                None
            } else {
                // Check remainder of line: only whitespace and optional `# comment` allowed.
                let rest_start = pos;
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                let rest = normalized[rest_start..pos].trim_matches(is_py_space);
                if rest.is_empty() || rest.starts_with('#') {
                    Some((unescape_dotenv_double_quoted(&raw), true))
                } else {
                    None
                }
            }
        } else if bytes[pos] == b'\'' {
            pos += 1;
            let mut raw = String::new();
            let mut closed = false;
            while pos < bytes.len() {
                let ch = normalized[pos..].chars().next().unwrap();
                pos += ch.len_utf8();
                if ch == '\\' && pos < bytes.len() && bytes[pos] == b'\'' {
                    pos += 1;
                    raw.push('\'');
                } else if ch == '\'' {
                    closed = true;
                    break;
                } else {
                    raw.push(ch);
                }
            }
            if !closed {
                None
            } else {
                let rest_start = pos;
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                let rest = normalized[rest_start..pos].trim_matches(is_py_space);
                if rest.is_empty() || rest.starts_with('#') {
                    Some((raw, false))
                } else {
                    None
                }
            }
        } else {
            // Unquoted value until `\n` or whitespace-preceded `#` (or leading `#`).
            let line_start = pos;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            let slice = &normalized[line_start..pos];
            let mut cut = slice.len();
            let mut prev_space = true;
            for (idx, ch) in slice.char_indices() {
                if ch == '#' && prev_space {
                    cut = idx;
                    break;
                }
                prev_space = is_py_space(ch);
            }
            let val = slice[..cut].trim_matches(is_py_space).to_owned();
            Some((val, true))
        };

        if let Some((raw_val, interpolate)) = parsed_val {
            let final_val = if interpolate {
                interpolate_dotenv_value(&raw_val, &values, env)
            } else {
                raw_val
            };
            if !values.contains_key(&key) {
                order.push(key.clone());
            }
            values.insert(key, Some(final_val));
        }
    }

    order
        .into_iter()
        .map(|k| {
            let v = values.get(&k).cloned().unwrap_or(None);
            (k, v)
        })
        .collect()
}

fn interpolate_dotenv_value(
    raw: &str,
    parsed: &BTreeMap<String, Option<String>>,
    env: &BTreeMap<String, String>,
) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find('}') else {
            out.push_str("${");
            out.push_str(after_open);
            return out;
        };
        let expr = &after_open[..end];
        let (var_name, default_val) = match expr.split_once(":-") {
            Some((name, dflt)) => (name, Some(dflt)),
            None => (expr, None),
        };
        if var_name.is_empty() {
            // `${}` or `${:-dflt}` stays literal when variable name is empty in python-dotenv.
            out.push_str(&rest[start..start + 2 + end + 1]);
        } else {
            let resolved = match parsed.get(var_name) {
                Some(Some(v)) => Some(v.as_str()),
                Some(None) => env.get(var_name).map(String::as_str),
                None => env.get(var_name).map(String::as_str),
            };
            if let Some(v) = resolved {
                out.push_str(v);
            } else if let Some(dflt) = default_val {
                out.push_str(dflt);
            }
        }
        rest = &after_open[end + 1..];
    }
    out.push_str(rest);
    out
}

fn unescape_dotenv_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('a') => out.push('\x07'),
                Some('b') => out.push('\x08'),
                Some('f') => out.push('\x0c'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('v') => out.push('\x0b'),
                Some('u') => {
                    let mut hex = String::with_capacity(4);
                    let mut clone = chars.clone();
                    for _ in 0..4 {
                        if let Some(h) = clone.next() {
                            hex.push(h);
                        }
                    }
                    if hex.len() == 4
                        && let Ok(code) = u32::from_str_radix(&hex, 16)
                        && let Some(decoded) = char::from_u32(code)
                    {
                        out.push(decoded);
                        chars = clone;
                    } else {
                        out.push_str("\\u");
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn format_dotenv_value(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value.chars().any(|c| {
            c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\\' | '$' | '`' | '\n' | '\r')
        });
    if !needs_quotes {
        return value.to_owned();
    }
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

fn read_dotenv_entry(path: &Path, service: &str, name: &str) -> PlatformResult<Option<String>> {
    let content = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(PlatformError::Io(err)),
    };
    let primary_key = dotenv_key_for(service, name);
    let compound_key = wincred_compound_name(Some(name), service);
    let mut primary_val = None;
    let mut compound_val = None;
    for (k, v) in parse_dotenv(&content, &BTreeMap::new()) {
        if let Some(val) = v {
            if k == primary_key {
                primary_val = Some(val);
            } else if k == compound_key {
                compound_val = Some(val);
            }
        }
    }
    Ok(primary_val.or(compound_val).filter(|v| !v.is_empty()))
}

fn write_dotenv_entry(path: &Path, service: &str, name: &str, value: &str) -> PlatformResult<()> {
    let parent = path.parent().ok_or_else(|| {
        PlatformError::InvalidInput("fallback .env path has no parent directory".to_owned())
    })?;
    std::fs::create_dir_all(parent)?;

    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(PlatformError::Io(err)),
    };

    let target_key = dotenv_key_for(service, name);
    let formatted_line = format!("{target_key}={}", format_dotenv_value(value));
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;

    for line in existing.lines() {
        if let Some((k, _)) = parse_dotenv_line(line)
            && k == target_key
        {
            if !replaced {
                lines.push(formatted_line.clone());
                replaced = true;
            }
            continue;
        }
        lines.push(line.to_owned());
    }
    if !replaced {
        lines.push(formatted_line);
    }

    let mut payload = lines.join("\n");
    payload.push('\n');
    atomic_write_private_file(path, payload.as_bytes())
}

fn remove_dotenv_entry(path: &Path, service: &str, name: &str) -> PlatformResult<bool> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(PlatformError::Io(err)),
    };

    let primary_key = dotenv_key_for(service, name);
    let compound_key = wincred_compound_name(Some(name), service);
    let mut lines: Vec<String> = Vec::new();
    let mut removed = false;

    for line in existing.lines() {
        if let Some((k, _)) = parse_dotenv_line(line)
            && (k == primary_key || k == compound_key)
        {
            removed = true;
            continue;
        }
        lines.push(line.to_owned());
    }

    if !removed {
        return Ok(false);
    }

    let mut payload = lines.join("\n");
    if !payload.is_empty() {
        payload.push('\n');
    }
    atomic_write_private_file(path, payload.as_bytes())?;
    Ok(true)
}

fn atomic_write_private_file(path: &Path, bytes: &[u8]) -> PlatformResult<()> {
    let parent = path.parent().ok_or_else(|| {
        PlatformError::InvalidInput("target path has no parent directory".to_owned())
    })?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("credentials");
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{nanos}.tmp"));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp_path, bytes)?;
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(PlatformError::Io(err));
    }
    Ok(())
}

fn is_secret_service_unavailable_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("cannot autolaunch d-bus")
        || lower.contains("failed to execute")
        || lower.contains("no such interface")
        || lower.contains("the name org.freedesktop.secrets was not provided")
        || lower.contains("cannot create an item in a locked collection")
        || lower.contains("unable to connect to d-bus")
        || lower.contains("dbus_session_bus_address")
}

/// Linux Secret Service credential store backed by `secret-tool` with an automatic
/// `<data_dir>/.env` fallback for headless / non-D-Bus environments.
///
/// Preserves OpenWhisper's `service` / `username` Secret Service attributes and Amendment 11
/// `<name>@<service>` fallback lookup semantics without ever passing secrets on the command line.
#[derive(Debug)]
pub struct LinuxSecretServiceStore<R: CommandRunner> {
    runner: R,
    fallback_env_path: Option<PathBuf>,
    unresponsive: AtomicBool,
    dotenv_lock: Mutex<()>,
}

impl LinuxSecretServiceStore<SystemCommandRunner> {
    /// Creates a production Linux Secret Service store using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> LinuxSecretServiceStore<R> {
    /// Creates a store backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            fallback_env_path: None,
            unresponsive: AtomicBool::new(false),
            dotenv_lock: Mutex::new(()),
        }
    }

    /// Configures an explicit `<data_dir>/.env` fallback file path (primarily for tests).
    #[must_use]
    pub fn with_fallback_env_path(mut self, path: PathBuf) -> Self {
        self.fallback_env_path = Some(path);
        self
    }

    /// Clears a latched unresponsive-keyring state so subsequent calls retry `secret-tool`.
    pub fn refresh(&self) {
        self.unresponsive.store(false, Ordering::Release);
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn resolved_dotenv_path(&self) -> Option<PathBuf> {
        self.fallback_env_path
            .clone()
            .or_else(|| resolve_linux_dotenv_path(&self.runner))
    }

    fn has_dbus_session(&self) -> bool {
        let non_empty = |k: &str| self.runner.env_var(k).is_some_and(|v| !v.trim().is_empty());
        non_empty("DBUS_SESSION_BUS_ADDRESS") || non_empty("XDG_RUNTIME_DIR")
    }

    fn secret_tool_usable(&self) -> bool {
        !self.unresponsive.load(Ordering::Acquire)
            && self.runner.which("secret-tool")
            && self.has_dbus_session()
    }

    fn lookup_secret_tool_exact(
        &self,
        target_service: &str,
        name: &str,
    ) -> Result<Option<String>, SecretToolProbeFailure> {
        let res = self.runner.run_with_options(
            "secret-tool",
            &["lookup", "service", target_service, "username", name],
            None,
            CommandOptions::with_timeout(SECRET_SERVICE_TIMEOUT),
        );
        match res {
            Ok(out) if out.success() => {
                let text = out.stdout_lossy();
                let trimmed = text.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(trimmed.to_owned()))
                }
            }
            Ok(out) => {
                let stderr = out.stderr_lossy();
                if is_secret_service_unavailable_stderr(&stderr) {
                    Err(SecretToolProbeFailure::Unavailable)
                } else {
                    // `secret-tool lookup` exits 1 with empty stderr when no item matches.
                    Ok(None)
                }
            }
            Err(CommandRunError::NotFound(_)) => Err(SecretToolProbeFailure::Unavailable),
            Err(CommandRunError::TimedOut { .. }) => {
                self.unresponsive.store(true, Ordering::Release);
                Err(SecretToolProbeFailure::TimedOut)
            }
            Err(CommandRunError::Io { message, .. }) => Err(SecretToolProbeFailure::Os(message)),
        }
    }
}

enum SecretToolProbeFailure {
    Unavailable,
    TimedOut,
    Os(String),
}

impl<R: CommandRunner> CredentialStore for LinuxSecretServiceStore<R> {
    fn retry_access(&self) {
        self.refresh();
    }

    fn status(&self) -> CredentialStatus {
        if self.unresponsive.load(Ordering::Acquire) {
            return CredentialStatus {
                available: false,
                backend_name: "Secret Service".to_owned(),
                reason: KEYRING_NO_RESPONSE.to_owned(),
            };
        }
        if self.secret_tool_usable() {
            return CredentialStatus {
                available: true,
                backend_name: "Secret Service".to_owned(),
                reason: String::new(),
            };
        }
        if self.resolved_dotenv_path().is_some() {
            return CredentialStatus {
                available: true,
                backend_name: "Linux data-dir .env fallback".to_owned(),
                reason:
                    "secret-tool or D-Bus Secret Service unavailable; using data-dir .env fallback."
                        .to_owned(),
            };
        }
        CredentialStatus {
            available: false,
            backend_name: "Secret Service".to_owned(),
            reason: "secret-tool is not installed and no data directory is configured.".to_owned(),
        }
    }

    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        if self.unresponsive.load(Ordering::Acquire) {
            return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
        }

        if self.secret_tool_usable() {
            match self.lookup_secret_tool_exact(service, name) {
                Ok(Some(val)) => return Ok(Some(val)),
                Ok(None) => {
                    let compound = wincred_compound_name(Some(name), service);
                    match self.lookup_secret_tool_exact(&compound, name) {
                        Ok(Some(val)) => return Ok(Some(val)),
                        Ok(None) => {}
                        Err(SecretToolProbeFailure::TimedOut) => {
                            return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
                        }
                        Err(SecretToolProbeFailure::Unavailable) => {}
                        Err(SecretToolProbeFailure::Os(msg)) => {
                            return Err(PlatformError::OsError {
                                operation: "secret-tool lookup",
                                code: None,
                                message: msg,
                            });
                        }
                    }
                }
                Err(SecretToolProbeFailure::TimedOut) => {
                    return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
                }
                Err(SecretToolProbeFailure::Unavailable) => {
                    // Fall through to `.env` fallback below.
                }
                Err(SecretToolProbeFailure::Os(msg)) => {
                    return Err(PlatformError::OsError {
                        operation: "secret-tool lookup",
                        code: None,
                        message: msg,
                    });
                }
            }
        }

        if let Some(dotenv_path) = self.resolved_dotenv_path() {
            let _guard = self.dotenv_lock.lock().expect("lock linux dotenv fallback");
            return read_dotenv_entry(&dotenv_path, service, name);
        }
        Ok(None)
    }

    fn set(&self, service: &str, name: &str, value: &str) -> PlatformResult<()> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;
        validate_target_part("credential value", value)?;

        if self.unresponsive.load(Ordering::Acquire) {
            return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
        }

        if self.secret_tool_usable() {
            let label = format!("{service}: {name}");
            let res = self.runner.run_with_options(
                "secret-tool",
                &[
                    "store", "--label", &label, "service", service, "username", name,
                ],
                Some(value.as_bytes()),
                CommandOptions::with_timeout(SECRET_SERVICE_PROMPT_TIMEOUT),
            );
            match res {
                Ok(out) if out.success() => return Ok(()),
                Ok(out) => {
                    let stderr = out.stderr_lossy();
                    if !is_secret_service_unavailable_stderr(&stderr) {
                        return Err(PlatformError::OsError {
                            operation: "secret-tool store",
                            code: out.status_code,
                            message: if stderr.trim().is_empty() {
                                "Couldn't save the key to Secret Service.".to_owned()
                            } else {
                                stderr.trim().to_owned()
                            },
                        });
                    }
                    // Fall through to data-dir `.env` fallback if D-Bus Secret Service is unreachable.
                }
                Err(CommandRunError::TimedOut { .. }) => {
                    self.unresponsive.store(true, Ordering::Release);
                    return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
                }
                Err(CommandRunError::NotFound(_)) => {
                    // Fall through to data-dir `.env` fallback.
                }
                Err(err) => return Err(err.into_platform_error("secret-tool store")),
            }
        }

        if let Some(dotenv_path) = self.resolved_dotenv_path() {
            let _guard = self.dotenv_lock.lock().expect("lock linux dotenv fallback");
            return write_dotenv_entry(&dotenv_path, service, name, value);
        }

        Err(PlatformError::Unavailable(
            "Secret Service is not available and no data directory is configured.".to_owned(),
        ))
    }

    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        if self.unresponsive.load(Ordering::Acquire) {
            return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
        }

        let mut removed = false;
        if self.secret_tool_usable() {
            let compound = wincred_compound_name(Some(name), service);
            for target_service in [service, compound.as_str()] {
                match self.lookup_secret_tool_exact(target_service, name) {
                    Ok(Some(_)) => {
                        let clear = self
                            .runner
                            .run_with_options(
                                "secret-tool",
                                &["clear", "service", target_service, "username", name],
                                None,
                                CommandOptions::with_timeout(SECRET_SERVICE_TIMEOUT),
                            )
                            .map_err(|err| {
                                if matches!(err, CommandRunError::TimedOut { .. }) {
                                    self.unresponsive.store(true, Ordering::Release);
                                    PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned())
                                } else {
                                    err.into_platform_error("secret-tool clear")
                                }
                            })?;
                        if !clear.success() {
                            return Err(PlatformError::OsError {
                                operation: "secret-tool clear",
                                code: clear.status_code,
                                message: clear.stderr_lossy().trim().to_owned(),
                            });
                        }
                        removed = true;
                    }
                    Ok(None) | Err(SecretToolProbeFailure::Unavailable) => {}
                    Err(SecretToolProbeFailure::TimedOut) => {
                        return Err(PlatformError::Unavailable(KEYRING_NO_RESPONSE.to_owned()));
                    }
                    Err(SecretToolProbeFailure::Os(msg)) => {
                        return Err(PlatformError::OsError {
                            operation: "secret-tool lookup",
                            code: None,
                            message: msg,
                        });
                    }
                }
            }
        }

        if let Some(dotenv_path) = self.resolved_dotenv_path() {
            let _guard = self.dotenv_lock.lock().expect("lock linux dotenv fallback");
            if remove_dotenv_entry(&dotenv_path, service, name)? {
                removed = true;
            }
        }

        Ok(removed)
    }
}

// ---------------------------------------------------------------------------
// macOS Keychain (`security` CLI)
// ---------------------------------------------------------------------------

/// Exit code returned by macOS `security` CLI when a keychain item does not exist (`errSecItemNotFound`).
const MACOS_ERR_SEC_ITEM_NOT_FOUND: i32 = 44;

fn is_macos_keychain_not_found(code: Option<i32>, stderr: &str) -> bool {
    code == Some(MACOS_ERR_SEC_ITEM_NOT_FOUND)
        || stderr
            .to_ascii_lowercase()
            .contains("could not be found in the keychain")
}

/// Escapes a double-quoted argument for macOS `security -i` interactive stdin commands.
fn quote_security_arg(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// macOS Keychain credential store backed by `/usr/bin/security` (via injectable [`CommandRunner`]).
///
/// Secrets written via [`CredentialStore::set`] are supplied over stdin to `security -i` so the
/// secret value never appears in process command-line arguments (`ps`). Reads and deletes honor
/// both `<service>` and Amendment 11 compound `<name>@<service>` naming.
#[derive(Debug)]
pub struct MacOsKeychainStore<R: CommandRunner> {
    runner: R,
}

impl MacOsKeychainStore<SystemCommandRunner> {
    /// Creates a production macOS Keychain store using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> MacOsKeychainStore<R> {
    /// Creates a store backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn find_exact(&self, target_service: &str, name: &str) -> PlatformResult<Option<String>> {
        let out = self
            .runner
            .run(
                "security",
                &[
                    "find-generic-password",
                    "-s",
                    target_service,
                    "-a",
                    name,
                    "-w",
                ],
                None,
            )
            .map_err(|err| err.into_platform_error("security find-generic-password"))?;

        if out.success() {
            let text = out.stdout_lossy();
            let trimmed = text.trim_end_matches(['\r', '\n']);
            return Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()));
        }
        let stderr = out.stderr_lossy();
        if is_macos_keychain_not_found(out.status_code, &stderr) {
            return Ok(None);
        }
        Err(PlatformError::OsError {
            operation: "security find-generic-password",
            code: out.status_code,
            message: stderr.trim().to_owned(),
        })
    }

    fn delete_exact(&self, target_service: &str, name: &str) -> PlatformResult<bool> {
        let out = self
            .runner
            .run(
                "security",
                &["delete-generic-password", "-s", target_service, "-a", name],
                None,
            )
            .map_err(|err| err.into_platform_error("security delete-generic-password"))?;

        if out.success() {
            return Ok(true);
        }
        let stderr = out.stderr_lossy();
        if is_macos_keychain_not_found(out.status_code, &stderr) {
            return Ok(false);
        }
        Err(PlatformError::OsError {
            operation: "security delete-generic-password",
            code: out.status_code,
            message: stderr.trim().to_owned(),
        })
    }
}

impl<R: CommandRunner> CredentialStore for MacOsKeychainStore<R> {
    fn status(&self) -> CredentialStatus {
        if self.runner.which("security") {
            CredentialStatus {
                available: true,
                backend_name: "macOS Keychain".to_owned(),
                reason: String::new(),
            }
        } else {
            CredentialStatus {
                available: false,
                backend_name: "macOS Keychain".to_owned(),
                reason: "macOS security CLI is not available.".to_owned(),
            }
        }
    }

    fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        if let Some(secret) = self.find_exact(service, name)? {
            return Ok(Some(secret));
        }
        let compound = wincred_compound_name(Some(name), service);
        self.find_exact(&compound, name)
    }

    fn set(&self, service: &str, name: &str, value: &str) -> PlatformResult<()> {
        for (label, part) in [
            ("service", service),
            ("credential name", name),
            ("credential value", value),
        ] {
            validate_target_part(label, part)?;
            if part.contains(['\n', '\r']) {
                return Err(PlatformError::InvalidInput(format!(
                    "macOS Keychain {label} cannot contain newline characters"
                )));
            }
        }

        // Supply the command via stdin to `security -i` so the secret never appears in argv.
        let script = format!(
            "add-generic-password -U -s {} -a {} -w {}\n",
            quote_security_arg(service),
            quote_security_arg(name),
            quote_security_arg(value),
        );
        let result = self.runner.run_with_options(
            "security",
            &["-i"],
            Some(script.as_bytes()),
            CommandOptions::with_timeout(SECRET_SERVICE_PROMPT_TIMEOUT),
        );
        // Best-effort scrub of the command script containing the secret.
        // SAFETY-free: mutate owned Vec<u8> bytes before dropping.
        let mut raw = script.into_bytes();
        raw.fill(0);
        drop(raw);

        let out = result.map_err(|err| err.into_platform_error("security add-generic-password"))?;
        if !out.success() {
            let stderr = out.stderr_lossy();
            return Err(PlatformError::OsError {
                operation: "security add-generic-password",
                code: out.status_code,
                message: if stderr.trim().is_empty() {
                    "Couldn't save the key to macOS Keychain.".to_owned()
                } else {
                    stderr.trim().to_owned()
                },
            });
        }
        Ok(())
    }

    fn remove(&self, service: &str, name: &str) -> PlatformResult<bool> {
        validate_target_part("service", service)?;
        validate_target_part("credential name", name)?;

        let mut deleted = self.delete_exact(service, name)?;
        let compound = wincred_compound_name(Some(name), service);
        if self.delete_exact(&compound, name)? {
            deleted = true;
        }
        Ok(deleted)
    }
}

/// Returns the default platform credential store for the current OS.
#[must_use]
pub fn default_credential_store() -> Box<dyn CredentialStore> {
    #[cfg(windows)]
    {
        Box::new(windows_credential_store())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsKeychainStore::system())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxSecretServiceStore::system())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Box::new(StubCredentialStore::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct FakeRawWinCred {
        targets: Mutex<HashMap<String, (RawWinCredEntry, String)>>,
    }

    impl FakeRawWinCred {
        fn snapshot(&self) -> HashMap<String, RawWinCredEntry> {
            self.targets
                .lock()
                .expect("lock fake wincred")
                .iter()
                .map(|(k, (entry, _))| (k.clone(), entry.clone()))
                .collect()
        }

        fn insert_raw(&self, target: &str, user_name: Option<&str>, blob: Vec<u8>) {
            self.targets.lock().expect("lock fake wincred").insert(
                target.to_owned(),
                (
                    RawWinCredEntry {
                        user_name: user_name.map(str::to_owned),
                        blob,
                        persist: CRED_PERSIST_ENTERPRISE,
                    },
                    KEYRING_COMMENT.to_owned(),
                ),
            );
        }
    }

    impl RawWinCredApi for FakeRawWinCred {
        fn read(&self, target: &str) -> PlatformResult<Option<RawWinCredEntry>> {
            Ok(self
                .targets
                .lock()
                .expect("lock fake wincred")
                .get(target)
                .map(|(entry, _)| entry.clone()))
        }

        fn write(
            &self,
            target: &str,
            user_name: Option<&str>,
            blob: &[u8],
            comment: &str,
            persist: u32,
        ) -> PlatformResult<()> {
            self.targets.lock().expect("lock fake wincred").insert(
                target.to_owned(),
                (
                    RawWinCredEntry {
                        user_name: user_name.map(str::to_owned),
                        blob: blob.to_vec(),
                        persist,
                    },
                    comment.to_owned(),
                ),
            );
            Ok(())
        }

        fn delete(&self, target: &str) -> PlatformResult<bool> {
            Ok(self
                .targets
                .lock()
                .expect("lock fake wincred")
                .remove(target)
                .is_some())
        }
    }

    #[test]
    fn memory_store_crud_and_fault_injection() {
        let store = MemoryCredentialStore::new();
        assert!(store.status().available);
        assert_eq!(store.get("OpenWhisper", "openai").unwrap(), None);
        assert!(!store.has("OpenWhisper", "openai").unwrap());

        store.set("OpenWhisper", "openai", "sk-secret-123").unwrap();
        assert!(store.has("OpenWhisper", "openai").unwrap());
        assert_eq!(
            store.get("OpenWhisper", "openai").unwrap().as_deref(),
            Some("sk-secret-123")
        );

        store.fail_next_read("simulated read error");
        assert!(store.get("OpenWhisper", "openai").is_err());
        assert_eq!(
            store.get("OpenWhisper", "openai").unwrap().as_deref(),
            Some("sk-secret-123")
        );

        store.fail_next_write("simulated write error");
        assert!(store.set("OpenWhisper", "openai", "sk-new").is_err());

        assert!(store.remove("OpenWhisper", "openai").unwrap());
        assert!(!store.remove("OpenWhisper", "openai").unwrap());

        store.set_unavailable("locked");
        assert!(!store.status().available);
        assert!(store.get("OpenWhisper", "openai").is_err());
        assert!(store.set("OpenWhisper", "openai", "x").is_err());
    }

    #[test]
    fn wincred_amendment_11_migration_and_fallback_read() {
        let store = WinCredStore::new(FakeRawWinCred::default());

        // 1. First write stores directly at `<service>` with UTF-16LE + CRED_PERSIST_ENTERPRISE.
        store.set("OpenWhisper", "openai", "sk-openai-1").unwrap();
        let snap = store.api().snapshot();
        assert_eq!(snap.len(), 1);
        let primary = snap.get("OpenWhisper").expect("primary target");
        assert_eq!(primary.user_name.as_deref(), Some("openai"));
        assert_eq!(primary.blob, encode_utf16le("sk-openai-1"));
        assert_eq!(primary.persist, CRED_PERSIST_ENTERPRISE);

        // 2. Second write under same service migrates `openai` to `openai@OpenWhisper`
        //    and stores `anthropic` at `OpenWhisper`.
        store.set("OpenWhisper", "anthropic", "sk-ant-2").unwrap();
        let snap = store.api().snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap["OpenWhisper"].user_name.as_deref(), Some("anthropic"));
        assert_eq!(
            snap["openai@OpenWhisper"].user_name.as_deref(),
            Some("openai")
        );

        // 3. Reading `anthropic` hits `<service>` directly; reading `openai` falls back to `<name>@<service>`.
        assert_eq!(
            store.get("OpenWhisper", "anthropic").unwrap().as_deref(),
            Some("sk-ant-2")
        );
        assert_eq!(
            store.get("OpenWhisper", "openai").unwrap().as_deref(),
            Some("sk-openai-1")
        );
        assert_eq!(store.get("OpenWhisper", "missing").unwrap(), None);
    }

    #[test]
    fn wincred_migrates_missing_username_to_none_compound_name() {
        let fake = FakeRawWinCred::default();
        fake.insert_raw("OpenWhisper", None, encode_utf16le("legacy-secret"));
        let store = WinCredStore::new(fake);

        store.set("OpenWhisper", "groq", "gsk-new").unwrap();
        let snap = store.api().snapshot();
        assert!(snap.contains_key("None@OpenWhisper"));
        assert_eq!(snap["None@OpenWhisper"].user_name, None);
        assert_eq!(snap["OpenWhisper"].user_name.as_deref(), Some("groq"));
    }

    #[test]
    fn wincred_remove_cleans_both_primary_and_compound_without_touching_others() {
        let store = WinCredStore::new(FakeRawWinCred::default());
        store.set("OpenWhisper", "first", "v1").unwrap();
        store.set("OpenWhisper", "second", "v2").unwrap();
        // Updating `first` moves `second` to compound and puts `first` at primary,
        // leaving `first@OpenWhisper` ALSO populated from the earlier migration!
        store.set("OpenWhisper", "first", "v1-updated").unwrap();

        assert!(store.remove("OpenWhisper", "first").unwrap());
        assert_eq!(store.get("OpenWhisper", "first").unwrap(), None);
        // `second` must still be intact.
        assert_eq!(
            store.get("OpenWhisper", "second").unwrap().as_deref(),
            Some("v2")
        );
        // Removing `first` again reports false.
        assert!(!store.remove("OpenWhisper", "first").unwrap());
    }

    #[test]
    fn wincred_blob_decoding_handles_utf16le_bom_utf16be_surrogates_and_utf8_fallback() {
        // UTF-16LE with emoji surrogate pair
        let emoji = "key-🔑-ok";
        let le = encode_utf16le(emoji);
        assert_eq!(decode_wincred_blob(&le).unwrap(), emoji);

        // UTF-16LE with BOM
        let mut le_bom = vec![0xFF, 0xFE];
        le_bom.extend_from_slice(&le);
        assert_eq!(decode_wincred_blob(&le_bom).unwrap(), emoji);

        // UTF-16BE with BOM
        let mut be_bom = vec![0xFE, 0xFF];
        for u in emoji.encode_utf16() {
            be_bom.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_wincred_blob(&be_bom).unwrap(), emoji);

        // Odd-length UTF-8 legacy fallback
        let utf8 = b"sk-odd-len!";
        assert_eq!(utf8.len() % 2, 1);
        assert_eq!(decode_wincred_blob(utf8).unwrap(), "sk-odd-len!");

        // Invalid UTF-16 (odd) AND invalid UTF-8
        let invalid = [0xFF, 0xFE, 0x80];
        assert!(matches!(
            decode_wincred_blob(&invalid),
            Err(PlatformError::DecodeError(_))
        ));
    }

    #[test]
    fn rejects_embedded_nul_in_service_or_name() {
        let store = MemoryCredentialStore::new();
        assert!(store.set("Open\0Whisper", "key", "val").is_err());
        assert!(store.get("OpenWhisper", "k\0ey").is_err());
        assert!(store.remove("OpenWhisper", "k\0ey").is_err());

        let win_store = WinCredStore::new(FakeRawWinCred::default());
        assert!(win_store.set("Open\0Whisper", "key", "val").is_err());
        assert!(win_store.get("OpenWhisper", "k\0ey").is_err());
    }

    #[test]
    fn wincred_updating_same_key_twice_reads_latest_and_removes_both_targets() {
        let store = WinCredStore::new(FakeRawWinCred::default());
        store.set("OpenWhisper", "openai", "v1").unwrap();
        store.set("OpenWhisper", "openai", "v2").unwrap();
        assert_eq!(
            store.get("OpenWhisper", "openai").unwrap().as_deref(),
            Some("v2")
        );
        assert!(store.remove("OpenWhisper", "openai").unwrap());
        assert_eq!(store.get("OpenWhisper", "openai").unwrap(), None);
        assert!(store.api().snapshot().is_empty());
    }

    #[test]
    fn stub_store_reports_unavailable() {
        let stub = StubCredentialStore::new("headless");
        assert!(!stub.status().available);
        assert_eq!(stub.get("OpenWhisper", "k").unwrap(), None);
        assert!(matches!(
            stub.set("OpenWhisper", "k", "v"),
            Err(PlatformError::Unavailable(_))
        ));
        assert!(matches!(
            stub.remove("OpenWhisper", "k"),
            Err(PlatformError::Unavailable(_))
        ));
    }

    #[test]
    fn linux_secret_tool_crud_compound_lookup_and_stdin_secret_isolation() {
        use crate::command::{CommandOutput, MockCommandRunner};

        let mock = MockCommandRunner::new()
            .with_tool("secret-tool")
            .with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus");
        let store = LinuxSecretServiceStore::new(mock.clone());
        let st = store.status();
        assert!(st.available);
        assert_eq!(st.backend_name, "Secret Service");

        // Store sends secret via stdin and NEVER in argv.
        mock.push_ok("");
        store
            .set(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY", "sk-live-secret")
            .expect("store via secret-tool");
        let calls = mock.recorded();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "secret-tool");
        assert_eq!(
            calls[0].args,
            vec![
                "store",
                "--label",
                "OpenWhisper: OPENAI_API_KEY",
                "service",
                "OpenWhisper",
                "username",
                "OPENAI_API_KEY",
            ]
        );
        assert!(!calls[0].args.iter().any(|a| a.contains("sk-live-secret")));
        assert_eq!(
            calls[0].stdin.as_deref(),
            Some(b"sk-live-secret".as_slice())
        );
        assert_eq!(calls[0].timeout, Some(SECRET_SERVICE_PROMPT_TIMEOUT));

        // Primary lookup miss falls back to Amendment 11 compound `<name>@<service>`.
        mock.clear_recorded();
        mock.push_err(1, "");
        mock.push_result(Ok(CommandOutput::ok("sk-migrated\n")));
        let found = store
            .get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
            .expect("compound lookup");
        assert_eq!(found.as_deref(), Some("sk-migrated"));
        let calls = mock.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].args,
            vec![
                "lookup",
                "service",
                "OpenWhisper",
                "username",
                "OPENAI_API_KEY"
            ]
        );
        assert_eq!(
            calls[1].args,
            vec![
                "lookup",
                "service",
                "OPENAI_API_KEY@OpenWhisper",
                "username",
                "OPENAI_API_KEY"
            ]
        );

        // Remove checks both primary & compound and clears whichever exists.
        mock.clear_recorded();
        mock.push_ok("sk-migrated"); // primary lookup hit
        mock.push_ok(""); // primary clear
        mock.push_err(1, ""); // compound lookup miss
        assert!(
            store
                .remove(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .expect("remove")
        );
        let calls = mock.recorded();
        assert_eq!(calls[1].args[0], "clear");
        assert_eq!(calls[1].args[2], "OpenWhisper");
    }

    #[test]
    fn linux_secret_service_timeout_latches_unresponsive_until_refresh() {
        use crate::command::{CommandRunError, MockCommandRunner};

        let mock = MockCommandRunner::new()
            .with_tool("secret-tool")
            .with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus");
        let store = LinuxSecretServiceStore::new(mock.clone());

        mock.push_result(Err(CommandRunError::TimedOut {
            program: "secret-tool".to_owned(),
            timeout: SECRET_SERVICE_TIMEOUT,
        }));
        let err = store
            .get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
            .expect_err("timeout must surface unavailable");
        assert!(matches!(err, PlatformError::Unavailable(ref m) if m == KEYRING_NO_RESPONSE));
        assert!(!store.status().available);
        assert_eq!(store.status().reason, KEYRING_NO_RESPONSE);

        // Subsequent calls fail immediately without spawning secret-tool again until refresh().
        let count_before = mock.recorded().len();
        assert!(store.get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY").is_err());
        assert_eq!(mock.recorded().len(), count_before);

        store.retry_access();
        assert!(store.status().available);
    }

    #[test]
    fn linux_dotenv_fallback_handles_crud_quoting_and_headless_mode() {
        use crate::command::MockCommandRunner;

        let tmp = tempfile::tempdir().expect("tempdir");
        let mock = MockCommandRunner::new()
            .with_env("OPENWHISPER_DATA_DIR", tmp.path().display().to_string());
        let store = LinuxSecretServiceStore::new(mock);

        let st = store.status();
        assert!(st.available);
        assert_eq!(st.backend_name, "Linux data-dir .env fallback");

        // Write, read, update, and remove values (including quotes and custom service scoping).
        assert_eq!(
            store.get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY").unwrap(),
            None
        );
        store
            .set(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY", "sk-plain-123")
            .unwrap();
        store
            .set(DEFAULT_SERVICE_NAME, "QUOTED_KEY", "val with \"quotes\" #1")
            .unwrap();
        store.set("OtherSvc", "TOKEN", "tok-999").unwrap();

        assert_eq!(
            store
                .get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .unwrap()
                .as_deref(),
            Some("sk-plain-123")
        );
        assert_eq!(
            store
                .get(DEFAULT_SERVICE_NAME, "QUOTED_KEY")
                .unwrap()
                .as_deref(),
            Some("val with \"quotes\" #1")
        );
        assert_eq!(
            store.get("OtherSvc", "TOKEN").unwrap().as_deref(),
            Some("tok-999")
        );

        // Updating preserves unrelated keys.
        store
            .set(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY", "sk-updated")
            .unwrap();
        assert_eq!(
            store
                .get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .unwrap()
                .as_deref(),
            Some("sk-updated")
        );
        assert_eq!(
            store.get("OtherSvc", "TOKEN").unwrap().as_deref(),
            Some("tok-999")
        );

        assert!(
            store
                .remove(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .unwrap()
        );
        assert!(
            !store
                .remove(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .unwrap()
        );
        assert_eq!(
            store.get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY").unwrap(),
            None
        );

        // D-Bus error when secret-tool IS installed still falls back cleanly to `.env`.
        let dbus_fail_mock = MockCommandRunner::new()
            .with_tool("secret-tool")
            .with_env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/broken")
            .with_env("OPENWHISPER_DATA_DIR", tmp.path().display().to_string());
        dbus_fail_mock.push_err(1, "Cannot autolaunch D-Bus without X11 $DISPLAY");
        let fallback_store = LinuxSecretServiceStore::new(dbus_fail_mock);
        assert_eq!(
            fallback_store
                .get(DEFAULT_SERVICE_NAME, "QUOTED_KEY")
                .unwrap()
                .as_deref(),
            Some("val with \"quotes\" #1")
        );
    }

    #[test]
    fn macos_keychain_crud_compound_lookup_and_stdin_secret_isolation() {
        use crate::command::MockCommandRunner;

        let mock = MockCommandRunner::new().with_tool("security");
        let store = MacOsKeychainStore::new(mock.clone());
        assert!(store.status().available);
        assert_eq!(store.status().backend_name, "macOS Keychain");

        // `set` passes command via stdin to `security -i`, never leaking secret in argv.
        mock.push_ok("");
        store
            .set(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY", "sk-mac-\"secret\"")
            .expect("macOS set");
        let calls = mock.recorded();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "security");
        assert_eq!(calls[0].args, vec!["-i"]);
        let stdin_text = String::from_utf8(calls[0].stdin.clone().unwrap()).unwrap();
        assert!(stdin_text.contains("add-generic-password -U"));
        assert!(stdin_text.contains("-s \"OpenWhisper\""));
        assert!(stdin_text.contains("-a \"OPENAI_API_KEY\""));
        assert!(stdin_text.contains("-w \"sk-mac-\\\"secret\\\"\""));

        // `get` tries primary, then compound `<name>@<service>` on exit 44 (errSecItemNotFound).
        mock.clear_recorded();
        mock.push_err(
            MACOS_ERR_SEC_ITEM_NOT_FOUND,
            "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.",
        );
        mock.push_ok("sk-compound-found\n");
        let val = store
            .get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
            .expect("macOS get");
        assert_eq!(val.as_deref(), Some("sk-compound-found"));
        let calls = mock.recorded();
        assert_eq!(
            calls[0].args,
            vec![
                "find-generic-password",
                "-s",
                "OpenWhisper",
                "-a",
                "OPENAI_API_KEY",
                "-w"
            ]
        );
        assert_eq!(
            calls[1].args,
            vec![
                "find-generic-password",
                "-s",
                "OPENAI_API_KEY@OpenWhisper",
                "-a",
                "OPENAI_API_KEY",
                "-w"
            ]
        );

        // `remove` deletes both primary and compound targets cleanly.
        mock.clear_recorded();
        mock.push_err(MACOS_ERR_SEC_ITEM_NOT_FOUND, "not found");
        mock.push_ok("");
        assert!(
            store
                .remove(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY")
                .expect("macOS remove")
        );

        // Real Keychain error (e.g. user canceled, exit 36) propagates as OsError.
        mock.push_err(36, "User interaction is not allowed.");
        assert!(matches!(
            store.get(DEFAULT_SERVICE_NAME, "OPENAI_API_KEY"),
            Err(PlatformError::OsError { code: Some(36), .. })
        ));

        // Unavailable when `security` binary is missing.
        let missing = MacOsKeychainStore::new(MockCommandRunner::new());
        assert!(!missing.status().available);
    }

    #[test]
    fn macos_keychain_set_rejects_newlines_and_nul_in_service_name_and_value() {
        use crate::command::MockCommandRunner;

        let mock = MockCommandRunner::new().with_tool("security");
        let store = MacOsKeychainStore::new(mock.clone());

        let bad_cases = [
            ("OpenWhisper\nquit", "OPENAI_API_KEY", "sk-1"),
            ("OpenWhisper\rquit", "OPENAI_API_KEY", "sk-1"),
            ("Open\0Whisper", "OPENAI_API_KEY", "sk-1"),
            ("OpenWhisper", "KEY\ndelete-keychain", "sk-1"),
            ("OpenWhisper", "KEY\rbad", "sk-1"),
            ("OpenWhisper", "KEY\0bad", "sk-1"),
            ("OpenWhisper", "OPENAI_API_KEY", "sk-1\nquit"),
            ("OpenWhisper", "OPENAI_API_KEY", "sk-1\rquit"),
            ("OpenWhisper", "OPENAI_API_KEY", "sk-1\0bad"),
        ];

        for (service, name, value) in bad_cases {
            let err = store
                .set(service, name, value)
                .expect_err("newline or NUL must be rejected");
            assert!(
                matches!(err, PlatformError::InvalidInput(_)),
                "expected InvalidInput for ({service:?}, {name:?}, {value:?}), got {err:?}"
            );
        }

        assert!(
            mock.recorded().is_empty(),
            "security CLI must not be invoked for rejected inputs"
        );
    }

    #[test]
    #[ignore = "interactive"]
    fn linux_live_secret_service_probe_interactive() {
        let store = LinuxSecretServiceStore::system();
        let _ = store.status();
    }
}
