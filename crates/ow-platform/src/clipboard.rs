//! Clipboard abstraction, snapshot & ownership-verified restore (`TemporaryClipboard`),
//! in-memory fake, Windows Win32 clipboard, Linux (`wl-copy`/`wl-paste`, `xclip`/`xsel`),
//! and macOS (`pbcopy`/`pbpaste`) clipboard implementations.

mod image;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::command::{
    CommandOptions, CommandRunner, DEFAULT_COMMAND_TIMEOUT, LinuxSessionKind, SystemCommandRunner,
    detect_linux_session, has_x11_display,
};
use crate::error::{PlatformError, PlatformResult};

/// Private clipboard format marking a staged auto-paste payload as ours.
pub const AUTO_PASTE_MARKER_FORMAT: &str = "application/x-openwhisper-auto-paste";

/// Default delay (ms) before restoring the user's previous clipboard after auto-paste.
pub const DEFAULT_RESTORE_DELAY_MS: u64 = 250;

/// Wraps an HTML fragment in a UTF-8 HTML document with `StartFragment`/`EndFragment` comments
/// unless it already starts with `<html` (case-insensitive after trimming Python-compatible
/// leading whitespace), matching `ui_qt/clipboard.py::_html_document` (`A06-35`).
#[must_use]
pub fn html_document(fragment: &str) -> String {
    let trimmed = fragment
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001C}'..='\u{001F}'));
    if trimmed.len() >= 5
        && trimmed.is_char_boundary(5)
        && trimmed[..5].eq_ignore_ascii_case("<html")
    {
        return fragment.to_owned();
    }
    format!(
        "<html><head><meta charset=\"utf-8\"></head><body><!--StartFragment-->{fragment}<!--EndFragment--></body></html>"
    )
}

/// Normalized rich clipboard payload containing plain text, optional wrapped HTML document, and
/// optional auto-paste ownership marker metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RichClipboardPayload {
    pub plain_text: String,
    pub html_document: Option<String>,
    pub marker_format: Option<String>,
    pub marker_bytes: Option<Vec<u8>>,
}

/// Builds a [`RichClipboardPayload`] wrapping any non-empty HTML fragment with [`html_document`]
/// and attaching [`AUTO_PASTE_MARKER_FORMAT`] metadata when `marker` is provided.
#[must_use]
pub fn build_rich_clipboard_payload(
    text: &str,
    html: Option<&str>,
    marker: Option<&[u8]>,
) -> RichClipboardPayload {
    let html_doc = html.filter(|h| !h.is_empty()).map(html_document);
    let (marker_format, marker_bytes) = match marker {
        Some(bytes) => (
            Some(AUTO_PASTE_MARKER_FORMAT.to_owned()),
            Some(bytes.to_vec()),
        ),
        None => (None, None),
    };
    RichClipboardPayload {
        plain_text: text.to_owned(),
        html_document: html_doc,
        marker_format,
        marker_bytes,
    }
}

/// Captured state of the OS clipboard prior to staging auto-paste text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipboardSnapshot {
    pub text: Option<String>,
    pub html: Option<String>,
    pub marker: Option<Vec<u8>>,
    pub sequence: Option<u64>,
}

impl ClipboardSnapshot {
    /// Returns `true` when the clipboard held no text or HTML content worth restoring.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        let text_empty = self.text.as_deref().is_none_or(str::is_empty);
        let html_empty = self.html.as_deref().is_none_or(str::is_empty);
        text_empty && html_empty
    }
}

/// Identifies a staged auto-paste write that owns a pending restore snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardLease {
    pub id: u64,
    pub token: Vec<u8>,
    pub html: Option<String>,
}

/// Outcome of staging transcript text onto the clipboard before auto-pasting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageResult {
    pub staged: bool,
    pub lease: Option<ClipboardLease>,
    pub snapshot_failed: bool,
}

/// Outcome of attempting to restore the user's previous clipboard after auto-paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    SkippedChanged,
    SkippedBlank,
    Failed(String),
}

/// Abstract OS clipboard port.
pub trait ClipboardPort: Send + Sync {
    /// Reads plain UTF-8 text from the clipboard, returning `Ok(None)` if no text is present.
    fn read_text(&self) -> PlatformResult<Option<String>>;

    /// Writes plain UTF-8 text to the clipboard, clearing any private auto-paste marker.
    fn write_text(&self, text: &str) -> PlatformResult<()> {
        self.write_rich_text(text, None, None)
    }

    /// Copy documents for pasting into a file manager or attachment field.
    /// Never silently replace a requested attachment with its pathname.
    fn write_files(&self, _files: &[PathBuf], _text: &str) -> PlatformResult<()> {
        Err(PlatformError::Clipboard(
            "File copying is unavailable on this desktop".into(),
        ))
    }

    /// Offer one screenshot as image data, a file and plain path text together.
    /// Use the supplied bytes without reopening the file.
    fn write_image_file(&self, _path: &std::path::Path, _png: &[u8]) -> PlatformResult<()> {
        Err(PlatformError::Clipboard(
            "Screenshot copying is unavailable on this desktop".into(),
        ))
    }

    /// Stage an attachment with a private marker in the same clipboard write.
    fn write_marked_file(&self, _file: &std::path::Path, _marker: &[u8; 16]) -> PlatformResult<()> {
        Err(PlatformError::Clipboard(
            "Marked attachments are unavailable on this desktop".into(),
        ))
    }

    fn owns_marked_file(&self, _file: &std::path::Path, marker: &[u8; 16]) -> bool {
        self.read_marker().ok().flatten().as_deref() == Some(marker)
    }

    /// Return false when a later copy superseded the attachment.
    fn replace_marked_file(
        &self,
        file: &std::path::Path,
        marker: &[u8; 16],
        text: &str,
    ) -> PlatformResult<bool> {
        if !self.owns_marked_file(file, marker) {
            return Ok(false);
        }
        self.write_text(text)?;
        Ok(true)
    }

    /// Writes plain text, optional HTML fragment, and an optional private ownership marker.
    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> PlatformResult<()>;

    /// Captures a snapshot of the current clipboard contents.
    fn snapshot(&self) -> PlatformResult<ClipboardSnapshot>;

    /// Restores a previously captured clipboard snapshot.
    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> PlatformResult<()>;

    /// Reads our private auto-paste marker bytes if currently present on the clipboard.
    fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>>;

    /// Returns the monotonic clipboard sequence number when supported by the OS.
    fn sequence_number(&self) -> Option<u64>;
}

/// One recording may hand its snapshot to one paste. A changed or missing
/// clipboard sequence always falls back to taking a new snapshot at delivery.
pub struct ClipboardPrefetch(ClipboardSnapshot);

impl ClipboardPrefetch {
    pub const DELAY: Duration = Duration::from_millis(100);

    pub fn capture(port: &dyn ClipboardPort) -> Option<Self> {
        let before = port.sequence_number()?;
        let snapshot = port.snapshot().ok()?;
        if snapshot.sequence != Some(before) || snapshot.marker.is_some() {
            return None;
        }
        Some(Self(snapshot))
    }

    fn take(self, port: &dyn ClipboardPort) -> Option<ClipboardSnapshot> {
        (port.sequence_number() == self.0.sequence).then_some(self.0)
    }
}

/// Ownership-verified clipboard save-and-restore manager used during auto-paste.
///
/// Before writing dictated text, `TemporaryClipboard` snapshots the user's clipboard and writes
/// a unique 16-byte private marker alongside the payload. When restoring, it checks whether the
/// marker is still present so a foreign copy made by the user during the restore window is never
/// overwritten.
#[derive(Debug)]
pub struct TemporaryClipboard<C: ClipboardPort> {
    port: C,
    next_lease_id: AtomicU64,
    pending: Option<ClipboardLease>,
    leases: HashMap<u64, ClipboardSnapshot>,
}

impl<C: ClipboardPort> TemporaryClipboard<C> {
    #[must_use]
    pub fn new(port: C) -> Self {
        Self {
            port,
            next_lease_id: AtomicU64::new(1),
            pending: None,
            leases: HashMap::new(),
        }
    }

    #[must_use]
    pub fn port(&self) -> &C {
        &self.port
    }

    #[must_use]
    pub fn pending_lease(&self) -> Option<&ClipboardLease> {
        self.pending.as_ref()
    }

    fn make_token(&self, lease_id: u64) -> Vec<u8> {
        let seq = self.port.sequence_number().unwrap_or(0);
        let mut token = Vec::with_capacity(16);
        token.extend_from_slice(&lease_id.to_le_bytes());
        token.extend_from_slice(&(seq ^ 0x5A5A_A5A5_1337_C0DEu64).to_le_bytes());
        token
    }

    /// Stages text (and optional HTML) onto the clipboard.
    ///
    /// If `restore` is true and the prior clipboard is non-blank, returns a [`ClipboardLease`]
    /// that can later be passed to [`Self::restore_now`] (or [`Self::restore_pending`]).
    pub fn stage_text(
        &mut self,
        text: &str,
        html: Option<&str>,
        restore: bool,
    ) -> PlatformResult<StageResult> {
        self.stage_prefetched(text, html, restore, None)
    }

    pub(crate) fn stage_prefetched(
        &mut self,
        text: &str,
        html: Option<&str>,
        restore: bool,
        prefetched: Option<ClipboardPrefetch>,
    ) -> PlatformResult<StageResult> {
        // Resolve any still-pending restore from an earlier paste so we snapshot the user's real clipboard.
        if let Some(prev) = self.pending.take() {
            let _ = self.restore_lease(&prev);
        }

        if !restore {
            self.port.write_rich_text(text, html, None)?;
            self.leases.clear();
            return Ok(StageResult {
                staged: true,
                lease: None,
                snapshot_failed: false,
            });
        }

        let snapshot = match prefetched
            .and_then(|item| item.take(&self.port))
            .map_or_else(|| self.port.snapshot(), Ok)
        {
            Ok(snap) => snap,
            Err(_) => {
                // Still deliver the dictation text even if snapshotting failed.
                self.port.write_rich_text(text, html, None)?;
                self.leases.clear();
                return Ok(StageResult {
                    staged: true,
                    lease: None,
                    snapshot_failed: true,
                });
            }
        };

        if snapshot.is_blank() {
            self.port.write_rich_text(text, html, None)?;
            self.leases.clear();
            return Ok(StageResult {
                staged: true,
                lease: None,
                snapshot_failed: false,
            });
        }

        let lease_id = self.next_lease_id.fetch_add(1, Ordering::Relaxed);
        let token = self.make_token(lease_id);
        self.port.write_rich_text(text, html, Some(&token))?;

        let verified = self.port.read_marker()?.as_deref() == Some(token.as_slice());
        if !verified {
            return Err(PlatformError::Clipboard(
                "staged clipboard marker could not be verified before auto-paste".to_owned(),
            ));
        }

        let lease = ClipboardLease {
            id: lease_id,
            token,
            html: html.map(str::to_owned),
        };
        self.leases.clear();
        self.leases.insert(lease.id, snapshot);
        self.pending = Some(lease.clone());

        Ok(StageResult {
            staged: true,
            lease: Some(lease),
            snapshot_failed: false,
        })
    }

    /// Returns `true` if the OS clipboard still carries the marker written for `lease`.
    #[must_use]
    pub fn owns_lease(&self, lease: &ClipboardLease) -> bool {
        self.port
            .read_marker()
            .ok()
            .flatten()
            .is_some_and(|bytes| bytes == lease.token)
    }

    /// Restores the snapshot associated with `lease` if and only if the clipboard still carries
    /// `lease`'s ownership marker.
    pub fn restore_now(&mut self, lease: &ClipboardLease) -> RestoreOutcome {
        if self.pending.as_ref().is_some_and(|p| p.id == lease.id) {
            self.pending = None;
        }
        self.restore_lease(lease)
    }

    /// Restores whichever lease is currently pending, if any.
    pub fn restore_pending(&mut self) -> Option<RestoreOutcome> {
        let lease = self.pending.take()?;
        Some(self.restore_lease(&lease))
    }

    /// Commits `text` (preserving `lease.html` when present) onto the clipboard without our
    /// temporary auto-paste marker and drops the pending restore lease, returning `true` only if
    /// `lease` still owned the clipboard (`ui_qt/clipboard.py::TemporaryClipboard.commit_text`).
    pub fn commit_text(&mut self, lease: &ClipboardLease, text: &str) -> bool {
        if !self.owns_lease(lease) {
            return false;
        }
        if self.pending.as_ref().is_some_and(|p| p.id == lease.id) {
            self.pending = None;
        }
        self.leases.remove(&lease.id);
        self.port
            .write_rich_text(text, lease.html.as_deref(), None)
            .is_ok()
    }

    /// Discards any pending restore lease without modifying the clipboard.
    pub fn discard_pending(&mut self) {
        self.pending = None;
        self.leases.clear();
    }

    fn restore_lease(&mut self, lease: &ClipboardLease) -> RestoreOutcome {
        let Some(snapshot) = self.leases.remove(&lease.id) else {
            return RestoreOutcome::SkippedChanged;
        };
        if snapshot.is_blank() {
            return RestoreOutcome::SkippedBlank;
        }
        if !self.owns_lease(lease) {
            return RestoreOutcome::SkippedChanged;
        }
        match self.port.restore_snapshot(&snapshot) {
            Ok(()) => RestoreOutcome::Restored,
            Err(err) => RestoreOutcome::Failed(err.to_string()),
        }
    }
}

/// Thread-safe in-memory fake implementation of [`ClipboardPort`] for unit tests.
#[derive(Debug, Default)]
pub struct FakeClipboard {
    state: Mutex<FakeClipboardState>,
}

#[derive(Debug, Default)]
struct FakeClipboardState {
    files: Vec<PathBuf>,
    image_png: Option<Vec<u8>>,
    text: Option<String>,
    html: Option<String>,
    marker: Option<Vec<u8>>,
    sequence: u64,
    fail_next_read: Option<String>,
    fail_next_write: Option<String>,
    fail_next_snapshot: Option<String>,
    fail_next_restore: Option<String>,
}

impl FakeClipboard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_text(text: impl Into<String>) -> Self {
        let cb = Self::new();
        cb.simulate_external_copy(text);
        cb
    }

    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .files
            .clone()
    }

    #[must_use]
    pub fn image_png(&self) -> Option<Vec<u8>> {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .image_png
            .clone()
    }

    /// Simulates another application copying text to the clipboard (clears our marker and bumps sequence).
    pub fn simulate_external_copy(&self, text: impl Into<String>) {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        guard.files.clear();
        guard.image_png = None;
        guard.text = Some(text.into());
        guard.html = None;
        guard.marker = None;
        guard.sequence += 1;
    }

    /// Simulates another application copying rich text (plain + HTML) to the clipboard.
    pub fn simulate_external_rich_copy(&self, text: impl Into<String>, html: impl Into<String>) {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        guard.files.clear();
        guard.image_png = None;
        guard.text = Some(text.into());
        guard.html = Some(html.into());
        guard.marker = None;
        guard.sequence += 1;
    }

    pub fn fail_next_read(&self, reason: impl Into<String>) {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .fail_next_read = Some(reason.into());
    }

    pub fn fail_next_write(&self, reason: impl Into<String>) {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .fail_next_write = Some(reason.into());
    }

    pub fn fail_next_snapshot(&self, reason: impl Into<String>) {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .fail_next_snapshot = Some(reason.into());
    }

    pub fn fail_next_restore(&self, reason: impl Into<String>) {
        self.state
            .lock()
            .expect("lock fake clipboard")
            .fail_next_restore = Some(reason.into());
    }
}

impl ClipboardPort for FakeClipboard {
    fn read_text(&self) -> PlatformResult<Option<String>> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_read.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        Ok(guard.text.clone())
    }

    fn write_marked_file(&self, file: &std::path::Path, marker: &[u8; 16]) -> PlatformResult<()> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_write.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        guard.files = vec![file.to_owned()];
        guard.image_png = None;
        guard.text = None;
        guard.html = None;
        guard.marker = Some(marker.to_vec());
        guard.sequence += 1;
        Ok(())
    }

    fn write_files(&self, files: &[PathBuf], text: &str) -> PlatformResult<()> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_write.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        guard.files = files.to_vec();
        guard.image_png = None;
        guard.text = (!text.is_empty()).then(|| text.to_owned());
        guard.html = None;
        guard.marker = None;
        guard.sequence += 1;
        Ok(())
    }

    fn write_image_file(&self, path: &std::path::Path, png: &[u8]) -> PlatformResult<()> {
        let text = image::validate(path, png)?;
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_write.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        guard.files = vec![path.to_owned()];
        guard.image_png = Some(png.to_vec());
        guard.text = Some(text.to_owned());
        guard.html = None;
        guard.marker = None;
        guard.sequence += 1;
        Ok(())
    }

    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> PlatformResult<()> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_write.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        guard.files.clear();
        guard.image_png = None;
        guard.text = Some(text.to_owned());
        guard.html = html.map(str::to_owned);
        guard.marker = marker.map(|m| m.to_vec());
        guard.sequence += 1;
        Ok(())
    }

    fn snapshot(&self) -> PlatformResult<ClipboardSnapshot> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_snapshot.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        Ok(ClipboardSnapshot {
            text: guard.text.clone(),
            html: guard.html.clone(),
            marker: guard.marker.clone(),
            sequence: Some(guard.sequence),
        })
    }

    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> PlatformResult<()> {
        let mut guard = self.state.lock().expect("lock fake clipboard");
        if let Some(msg) = guard.fail_next_restore.take() {
            return Err(PlatformError::Clipboard(msg));
        }
        guard.files.clear();
        guard.image_png = None;
        guard.text = snapshot.text.clone();
        guard.html = snapshot.html.clone();
        guard.marker = snapshot.marker.clone();
        guard.sequence += 1;
        Ok(())
    }

    fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>> {
        let guard = self.state.lock().expect("lock fake clipboard");
        Ok(guard.marker.clone())
    }

    fn sequence_number(&self) -> Option<u64> {
        Some(self.state.lock().expect("lock fake clipboard").sequence)
    }
}

/// Portable stub clipboard for headless/unsupported platforms.
#[derive(Debug, Default, Clone)]
pub struct StubClipboard;

impl ClipboardPort for StubClipboard {
    fn read_text(&self) -> PlatformResult<Option<String>> {
        Err(PlatformError::Unavailable(
            "Clipboard is unavailable on this platform.".to_owned(),
        ))
    }

    fn write_rich_text(
        &self,
        _text: &str,
        _html: Option<&str>,
        _marker: Option<&[u8]>,
    ) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Clipboard is unavailable on this platform.".to_owned(),
        ))
    }

    fn snapshot(&self) -> PlatformResult<ClipboardSnapshot> {
        Err(PlatformError::Unavailable(
            "Clipboard is unavailable on this platform.".to_owned(),
        ))
    }

    fn restore_snapshot(&self, _snapshot: &ClipboardSnapshot) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Clipboard is unavailable on this platform.".to_owned(),
        ))
    }

    fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>> {
        Ok(None)
    }

    fn sequence_number(&self) -> Option<u64> {
        None
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    use super::{AUTO_PASTE_MARKER_FORMAT, ClipboardPort, ClipboardSnapshot, image};
    use crate::error::{PlatformError, PlatformResult};

    const OPEN_RETRIES: usize = 8;
    const OPEN_RETRY_DELAY: Duration = Duration::from_millis(10);

    fn to_wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn register_format(name: &str) -> PlatformResult<u32> {
        let wide = to_wide_nul(name);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string.
        let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
        if id == 0 {
            // SAFETY: Reading Win32 error immediately after failure.
            let code = unsafe { GetLastError() };
            return Err(PlatformError::OsError {
                operation: "RegisterClipboardFormatW",
                code: Some(code as i32),
                message: std::io::Error::from_raw_os_error(code as i32).to_string(),
            });
        }
        Ok(id)
    }

    struct OpenClipboardGuard(windows_sys::Win32::Foundation::HWND);

    /// DROPFILES followed by a double-NUL-terminated UTF-16 path list.
    fn file_drop(files: &[PathBuf]) -> PlatformResult<Vec<u8>> {
        if files.is_empty() {
            return Err(PlatformError::Clipboard("No files to copy".into()));
        }
        let mut bytes = vec![0; 20];
        bytes[0] = 20; // pFiles, offset from the beginning of DROPFILES
        bytes[16] = 1; // fWide
        for path in files {
            if !path.is_absolute() || path.as_os_str().encode_wide().any(|c| c == 0) {
                return Err(PlatformError::Clipboard(
                    "Invalid clipboard file path".into(),
                ));
            }
            bytes.extend(
                path.as_os_str()
                    .encode_wide()
                    .chain([0])
                    .flat_map(u16::to_le_bytes),
            );
        }
        bytes.extend([0, 0]);
        Ok(bytes)
    }

    #[cfg(test)]
    #[test]
    fn file_drop_uses_utf16_and_a_final_empty_string() {
        let paths = [
            PathBuf::from(r"C:\My files\guide.pdf"),
            PathBuf::from("D:\\\u{1f4d6}.docx"),
        ];
        let data = file_drop(&paths).unwrap();
        assert_eq!(
            &data[..20],
            &[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]
        );
        let words: Vec<_> = data[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        assert_eq!(
            String::from_utf16(&words).unwrap(),
            "C:\\My files\\guide.pdf\0D:\\\u{1f4d6}.docx\0\0"
        );
        assert!(file_drop(&["relative.pdf".into()]).is_err());
        assert!(file_drop(&[]).is_err());
    }

    impl OpenClipboardGuard {
        fn open() -> PlatformResult<Self> {
            Self::open_for(ptr::null_mut())
        }

        fn for_write() -> PlatformResult<Self> {
            let guard = Self::with_owner()?;
            guard.clear()?;
            Ok(guard)
        }

        fn with_owner() -> PlatformResult<Self> {
            // EmptyClipboard needs an owner for subsequent SetClipboardData calls.
            let class = to_wide_nul("STATIC");
            // SAFETY: A system class and message-only parent create an invisible
            // window on this thread. No user pointers or callbacks are installed.
            let owner = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            if owner.is_null() {
                return Err(PlatformError::Clipboard(
                    "Cannot create clipboard owner".into(),
                ));
            }
            Self::open_for(owner)
        }

        fn clear(&self) -> PlatformResult<()> {
            // SAFETY: The clipboard is open and belongs to this thread.
            if unsafe { EmptyClipboard() } == 0 {
                return Err(PlatformError::Clipboard("Cannot empty clipboard".into()));
            }
            Ok(())
        }

        fn open_for(owner: windows_sys::Win32::Foundation::HWND) -> PlatformResult<Self> {
            for attempt in 0..OPEN_RETRIES {
                // SAFETY: Owner is null for reads or a live window on this thread.
                if unsafe { OpenClipboard(owner) } != 0 {
                    return Ok(Self(owner));
                }
                if attempt + 1 < OPEN_RETRIES {
                    thread::sleep(OPEN_RETRY_DELAY);
                }
            }
            // SAFETY: Reading Win32 error after retries exhausted.
            let code = unsafe { GetLastError() };
            if !owner.is_null() {
                // SAFETY: The guard never took ownership of this thread's window.
                unsafe { DestroyWindow(owner) };
            }
            Err(PlatformError::OsError {
                operation: "OpenClipboard",
                code: Some(code as i32),
                message: std::io::Error::from_raw_os_error(code as i32).to_string(),
            })
        }
    }

    impl Drop for OpenClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Guard was constructed only after a successful `OpenClipboard`.
            unsafe {
                CloseClipboard();
                if !self.0.is_null() {
                    // SAFETY: This guard owns the message-only window on this thread.
                    DestroyWindow(self.0);
                }
            }
        }
    }

    fn read_unicode_locked() -> PlatformResult<Option<String>> {
        // SAFETY: Clipboard is open via `OpenClipboardGuard`.
        if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) } == 0 {
            return Ok(None);
        }
        // SAFETY: Clipboard is open and format is available.
        let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
        if handle.is_null() {
            return Ok(None);
        }
        // SAFETY: Locking clipboard global memory handle for read-only inspection.
        let ptr = unsafe { GlobalLock(handle) }.cast::<u16>();
        if ptr.is_null() {
            return Err(PlatformError::Clipboard(
                "GlobalLock failed reading CF_UNICODETEXT".to_owned(),
            ));
        }
        // SAFETY: Computing buffer byte capacity from `GlobalSize` to bound scan safely.
        let max_units = unsafe { GlobalSize(handle) } / 2;
        let mut len = 0usize;
        // SAFETY: Reading within `[0, max_units)` while handle is locked.
        while len < max_units && unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: Slice of `len <= max_units` valid `u16` elements while locked.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let text = String::from_utf16_lossy(slice);
        // SAFETY: Unlocking the handle locked above.
        unsafe { GlobalUnlock(handle) };
        Ok(Some(text))
    }

    fn read_bytes_locked(format: u32) -> PlatformResult<Option<Vec<u8>>> {
        // SAFETY: Clipboard is open via `OpenClipboardGuard`.
        if unsafe { IsClipboardFormatAvailable(format) } == 0 {
            return Ok(None);
        }
        // SAFETY: Clipboard is open and format is available.
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            return Ok(None);
        }
        // SAFETY: Reading size of clipboard global handle.
        let size = unsafe { GlobalSize(handle) };
        if size == 0 {
            return Ok(Some(Vec::new()));
        }
        // SAFETY: Locking global handle for reading `size` bytes.
        let ptr = unsafe { GlobalLock(handle) }.cast::<u8>();
        if ptr.is_null() {
            return Err(PlatformError::Clipboard(
                "GlobalLock failed reading custom clipboard format".to_owned(),
            ));
        }
        // SAFETY: `ptr` is valid for `size` bytes while locked.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
        // SAFETY: Unlocking handle locked above.
        unsafe { GlobalUnlock(handle) };
        Ok(Some(bytes))
    }

    fn set_bytes_locked(format: u32, data: &[u8]) -> PlatformResult<()> {
        // SAFETY: Allocating moveable global memory required by `SetClipboardData`.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) };
        if handle.is_null() {
            return Err(PlatformError::Clipboard("GlobalAlloc failed".to_owned()));
        }
        // SAFETY: Locking freshly allocated buffer of `data.len()` bytes.
        let dst = unsafe { GlobalLock(handle) }.cast::<u8>();
        if dst.is_null() {
            // SAFETY: Ownership was not transferred to clipboard; free it.
            unsafe { GlobalFree(handle) };
            return Err(PlatformError::Clipboard("GlobalLock failed".to_owned()));
        }
        // SAFETY: `dst` has capacity `data.len()` and does not overlap `data`.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            GlobalUnlock(handle);
        }
        // SAFETY: Transferring global memory ownership to the open clipboard.
        let res = unsafe { SetClipboardData(format, handle as HANDLE) };
        if res.is_null() {
            // SAFETY: `SetClipboardData` failed, so we still own `handle` and must free it.
            unsafe { GlobalFree(handle) };
            // SAFETY: Reading Win32 last error immediately after failure.
            let code = unsafe { GetLastError() };
            return Err(PlatformError::OsError {
                operation: "SetClipboardData",
                code: Some(code as i32),
                message: std::io::Error::from_raw_os_error(code as i32).to_string(),
            });
        }
        Ok(())
    }

    /// Real Windows Win32 clipboard implementation.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct WindowsClipboard;

    impl ClipboardPort for WindowsClipboard {
        fn read_text(&self) -> PlatformResult<Option<String>> {
            let _guard = OpenClipboardGuard::open()?;
            read_unicode_locked()
        }

        fn write_marked_file(
            &self,
            file: &std::path::Path,
            marker: &[u8; 16],
        ) -> PlatformResult<()> {
            let data = file_drop(&[file.to_owned()])?;
            let format = register_format(AUTO_PASTE_MARKER_FORMAT)?;
            let _guard = OpenClipboardGuard::for_write()?;
            set_bytes_locked(u32::from(CF_HDROP), &data)?;
            set_bytes_locked(format, marker)
        }

        fn replace_marked_file(
            &self,
            _file: &std::path::Path,
            marker: &[u8; 16],
            text: &str,
        ) -> PlatformResult<bool> {
            // Keep the clipboard open across verification and replacement. A copy
            // made while waiting for OpenClipboard must never be overwritten.
            let format = register_format(AUTO_PASTE_MARKER_FORMAT)?;
            let wide: Vec<_> = to_wide_nul(text)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            let guard = OpenClipboardGuard::with_owner()?;
            if read_bytes_locked(format)?.as_deref() != Some(marker) {
                return Ok(false);
            }
            guard.clear()?;
            set_bytes_locked(u32::from(CF_UNICODETEXT), &wide)?;
            Ok(true)
        }

        fn write_files(&self, files: &[PathBuf], text: &str) -> PlatformResult<()> {
            let data = file_drop(files)?;
            let _guard = OpenClipboardGuard::for_write()?;
            set_bytes_locked(u32::from(CF_HDROP), &data)?;
            if !text.is_empty() {
                let wide: Vec<_> = to_wide_nul(text)
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect();
                set_bytes_locked(u32::from(CF_UNICODETEXT), &wide)?;
            }
            Ok(())
        }

        fn write_image_file(&self, path: &std::path::Path, png: &[u8]) -> PlatformResult<()> {
            // Prepare every format before opening or clearing the user's clipboard.
            let text = image::path_text(path)?;
            let wide: Vec<_> = to_wide_nul(text)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            let files = file_drop(&[path.to_owned()])?;
            let dib = image::dib(png)?;
            let png_format = register_format("PNG")?;
            let _guard = OpenClipboardGuard::for_write()?;
            set_bytes_locked(png_format, png)?;
            set_bytes_locked(u32::from(CF_DIB), &dib)?;
            set_bytes_locked(u32::from(CF_HDROP), &files)?;
            set_bytes_locked(u32::from(CF_UNICODETEXT), &wide)
        }

        fn write_rich_text(
            &self,
            text: &str,
            html: Option<&str>,
            marker: Option<&[u8]>,
        ) -> PlatformResult<()> {
            let html_fmt = if html.is_some() {
                Some(register_format("HTML Format")?)
            } else {
                None
            };
            let marker_fmt = if marker.is_some() {
                Some(register_format(AUTO_PASTE_MARKER_FORMAT)?)
            } else {
                None
            };

            let _guard = OpenClipboardGuard::for_write()?;
            let wide = to_wide_nul(text);
            let mut text_bytes = Vec::with_capacity(wide.len() * 2);
            for unit in wide {
                text_bytes.extend_from_slice(&unit.to_le_bytes());
            }
            set_bytes_locked(u32::from(CF_UNICODETEXT), &text_bytes)?;

            if let (Some(fmt), Some(html_str)) = (html_fmt, html) {
                let mut bytes = html_str.as_bytes().to_vec();
                bytes.push(0);
                set_bytes_locked(fmt, &bytes)?;
            }

            if let (Some(fmt), Some(marker_bytes)) = (marker_fmt, marker) {
                set_bytes_locked(fmt, marker_bytes)?;
            }

            Ok(())
        }

        fn snapshot(&self) -> PlatformResult<ClipboardSnapshot> {
            let html_fmt = register_format("HTML Format")?;
            let marker_fmt = register_format(AUTO_PASTE_MARKER_FORMAT)?;
            let _guard = OpenClipboardGuard::open()?;
            let text = read_unicode_locked()?;
            let html = read_bytes_locked(html_fmt)?.map(|mut b| {
                if b.last() == Some(&0) {
                    b.pop();
                }
                String::from_utf8_lossy(&b).into_owned()
            });
            let marker = read_bytes_locked(marker_fmt)?;
            Ok(ClipboardSnapshot {
                text,
                html,
                marker,
                sequence: self.sequence_number(),
            })
        }

        fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> PlatformResult<()> {
            let text = snapshot.text.as_deref().unwrap_or("");
            self.write_rich_text(text, snapshot.html.as_deref(), snapshot.marker.as_deref())
        }

        fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>> {
            let marker_fmt = register_format(AUTO_PASTE_MARKER_FORMAT)?;
            let _guard = OpenClipboardGuard::open()?;
            read_bytes_locked(marker_fmt)
        }

        fn sequence_number(&self) -> Option<u64> {
            // SAFETY: `GetClipboardSequenceNumber` is a safe read-only Win32 query.
            let sequence = unsafe { GetClipboardSequenceNumber() };
            (sequence != 0).then_some(u64::from(sequence))
        }
    }
}

#[cfg(windows)]
pub use win32::WindowsClipboard;

// ---------------------------------------------------------------------------
// Linux Clipboard (`wl-copy`/`wl-paste`, `xclip`, `xsel`)
// ---------------------------------------------------------------------------

/// Active Linux clipboard CLI backend chosen for the current desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxClipboardBackend {
    /// Wayland native `wl-clipboard` (`wl-copy` / `wl-paste`).
    WaylandWlClipboard,
    /// X11 `xclip -selection clipboard`.
    X11Xclip,
    /// X11 `xsel --clipboard`.
    X11Xsel,
}

fn select_linux_clipboard_backend(
    runner: &dyn CommandRunner,
) -> PlatformResult<LinuxClipboardBackend> {
    let has_wl = runner.which("wl-copy") && runner.which("wl-paste");
    let has_xclip = runner.which("xclip");
    let has_xsel = runner.which("xsel");
    let session = detect_linux_session(runner);

    match session {
        LinuxSessionKind::Hyprland | LinuxSessionKind::Wayland => {
            if has_wl {
                return Ok(LinuxClipboardBackend::WaylandWlClipboard);
            }
            if has_x11_display(runner) {
                if has_xclip {
                    return Ok(LinuxClipboardBackend::X11Xclip);
                }
                if has_xsel {
                    return Ok(LinuxClipboardBackend::X11Xsel);
                }
            }
            Err(PlatformError::Unavailable(
                "Wayland clipboard requires wl-clipboard (wl-copy and wl-paste).".to_owned(),
            ))
        }
        LinuxSessionKind::X11 => {
            if has_xclip {
                return Ok(LinuxClipboardBackend::X11Xclip);
            }
            if has_xsel {
                return Ok(LinuxClipboardBackend::X11Xsel);
            }
            if has_wl {
                return Ok(LinuxClipboardBackend::WaylandWlClipboard);
            }
            Err(PlatformError::Unavailable(
                "X11 clipboard requires xclip or xsel.".to_owned(),
            ))
        }
        LinuxSessionKind::Headless => Err(PlatformError::Unavailable(
            "No Wayland or X11 display session detected for clipboard access.".to_owned(),
        )),
    }
}

fn is_empty_clipboard_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("nothing is copied")
        || lower.contains("no selection")
        || lower.contains("target string not available")
        || lower.contains("target utf8_string not available")
        || lower.contains("selection doesn't exist")
        || lower.contains("can't convert")
}

/// Ownership-tracking state shared by text-only CLI clipboards (Linux & macOS).
#[derive(Debug, Default)]
struct TrackedMarker {
    staged_text: String,
    staged_html: Option<String>,
    token: Vec<u8>,
    expected_sequence: Option<u64>,
}

/// Linux clipboard implementation supporting Wayland (`wl-copy`/`wl-paste`) and X11
/// (`xclip`/`xsel`) with automatic session detection and tracked ownership verification
/// for [`TemporaryClipboard`].
#[derive(Debug)]
pub struct LinuxClipboard<R: CommandRunner> {
    runner: R,
    marker_state: Mutex<Option<TrackedMarker>>,
    image_writer: Option<fn(image::LinuxTargets) -> PlatformResult<()>>,
}

impl LinuxClipboard<SystemCommandRunner> {
    /// Creates a production Linux clipboard using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        let runner = SystemCommandRunner::new();
        #[cfg(all(target_os = "linux", feature = "gtk-clipboard"))]
        {
            Self {
                image_writer: Some(image::write_gtk),
                ..Self::new(runner)
            }
        }
        #[cfg(not(all(target_os = "linux", feature = "gtk-clipboard")))]
        {
            Self::new(runner)
        }
    }
}

// text/uri-list permits comment lines. A fresh marker distinguishes another
// copy of the same file even on desktops with no clipboard change counter.
fn marked_uri(file: &std::path::Path, marker: &[u8; 16]) -> PlatformResult<String> {
    let uri = url::Url::from_file_path(file)
        .map_err(|()| PlatformError::Clipboard("Invalid clipboard file path".into()))?;
    Ok(format!(
        "# openwhisper-{:032x}\r\n{uri}\r\n",
        u128::from_be_bytes(*marker)
    ))
}

impl<R: CommandRunner> LinuxClipboard<R> {
    fn write_uris(&self, data: &str) -> PlatformResult<()> {
        let (cmd, args): (&str, &[&str]) = match self.active_backend()? {
            LinuxClipboardBackend::WaylandWlClipboard => ("wl-copy", &["--type", "text/uri-list"]),
            LinuxClipboardBackend::X11Xclip => (
                "xclip",
                &["-selection", "clipboard", "-t", "text/uri-list", "-in"],
            ),
            LinuxClipboardBackend::X11Xsel => {
                return Err(PlatformError::Clipboard(
                    "Install xclip to copy files".into(),
                ));
            }
        };
        let out = self
            .runner
            .run_with_options(
                cmd,
                args,
                Some(data.as_bytes()),
                CommandOptions::detached_writer(DEFAULT_COMMAND_TIMEOUT),
            )
            .map_err(|err| err.into_platform_error(cmd))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(out.stderr_lossy()));
        }
        *self
            .marker_state
            .lock()
            .expect("lock linux clipboard marker") = None;
        Ok(())
    }

    /// Creates a Linux clipboard backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            marker_state: Mutex::new(None),
            image_writer: None,
        }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    /// Resolves which Linux clipboard backend will be used for the current session.
    pub fn active_backend(&self) -> PlatformResult<LinuxClipboardBackend> {
        select_linux_clipboard_backend(&self.runner)
    }

    fn read_with_backend(&self, backend: LinuxClipboardBackend) -> PlatformResult<Option<String>> {
        match backend {
            LinuxClipboardBackend::WaylandWlClipboard => {
                let out = self
                    .runner
                    .run(
                        "wl-paste",
                        &["--no-newline", "--type", "text/plain;charset=utf-8"],
                        None,
                    )
                    .map_err(|err| err.into_platform_error("wl-paste"))?;
                if out.success() {
                    let text = out.stdout_lossy();
                    return Ok((!text.is_empty()).then_some(text));
                }
                let stderr = out.stderr_lossy();
                if is_empty_clipboard_stderr(&stderr) {
                    return Ok(None);
                }
                // Fallback to untyped plain-text paste when a Wayland client only offers `text/plain`.
                let fallback = self
                    .runner
                    .run("wl-paste", &["--no-newline"], None)
                    .map_err(|err| err.into_platform_error("wl-paste"))?;
                if fallback.success() {
                    let text = fallback.stdout_lossy();
                    return Ok((!text.is_empty()).then_some(text));
                }
                let fb_stderr = fallback.stderr_lossy();
                if is_empty_clipboard_stderr(&fb_stderr) {
                    return Ok(None);
                }
                Err(PlatformError::Clipboard(format!(
                    "wl-paste failed: {}",
                    fb_stderr.trim()
                )))
            }
            LinuxClipboardBackend::X11Xclip => {
                let out = self
                    .runner
                    .run("xclip", &["-selection", "clipboard", "-out"], None)
                    .map_err(|err| err.into_platform_error("xclip"))?;
                if out.success() {
                    let text = out.stdout_lossy();
                    return Ok((!text.is_empty()).then_some(text));
                }
                let stderr = out.stderr_lossy();
                if is_empty_clipboard_stderr(&stderr) || stderr.trim().is_empty() {
                    return Ok(None);
                }
                Err(PlatformError::Clipboard(format!(
                    "xclip read failed: {}",
                    stderr.trim()
                )))
            }
            LinuxClipboardBackend::X11Xsel => {
                let out = self
                    .runner
                    .run("xsel", &["--clipboard", "--output"], None)
                    .map_err(|err| err.into_platform_error("xsel"))?;
                if out.success() {
                    let text = out.stdout_lossy();
                    return Ok((!text.is_empty()).then_some(text));
                }
                let stderr = out.stderr_lossy();
                if is_empty_clipboard_stderr(&stderr) || stderr.trim().is_empty() {
                    return Ok(None);
                }
                Err(PlatformError::Clipboard(format!(
                    "xsel read failed: {}",
                    stderr.trim()
                )))
            }
        }
    }

    fn write_with_backend(&self, backend: LinuxClipboardBackend, text: &str) -> PlatformResult<()> {
        let opts = CommandOptions::detached_writer(DEFAULT_COMMAND_TIMEOUT);
        let out = match backend {
            LinuxClipboardBackend::WaylandWlClipboard => if text.is_empty() {
                self.runner
                    .run_with_options("wl-copy", &["--clear"], None, opts)
            } else {
                self.runner.run_with_options(
                    "wl-copy",
                    &["--type", "text/plain;charset=utf-8"],
                    Some(text.as_bytes()),
                    opts,
                )
            }
            .map_err(|err| err.into_platform_error("wl-copy"))?,
            LinuxClipboardBackend::X11Xclip => self
                .runner
                .run_with_options(
                    "xclip",
                    &["-selection", "clipboard", "-in"],
                    Some(text.as_bytes()),
                    opts,
                )
                .map_err(|err| err.into_platform_error("xclip"))?,
            LinuxClipboardBackend::X11Xsel => if text.is_empty() {
                self.runner
                    .run_with_options("xsel", &["--clipboard", "--clear"], None, opts)
            } else {
                self.runner.run_with_options(
                    "xsel",
                    &["--clipboard", "--input"],
                    Some(text.as_bytes()),
                    opts,
                )
            }
            .map_err(|err| err.into_platform_error("xsel"))?,
        };

        if !out.success() {
            return Err(PlatformError::Clipboard(format!(
                "clipboard write failed (code={:?}): {}",
                out.status_code,
                out.stderr_lossy().trim()
            )));
        }
        Ok(())
    }
}

impl<R: CommandRunner> ClipboardPort for LinuxClipboard<R> {
    fn read_text(&self) -> PlatformResult<Option<String>> {
        let backend = self.active_backend()?;
        self.read_with_backend(backend)
    }

    fn write_files(&self, files: &[PathBuf], text: &str) -> PlatformResult<()> {
        if files.is_empty() || !text.is_empty() {
            return Err(PlatformError::Clipboard(
                "Choose a file or Markdown separately on this desktop".into(),
            ));
        }
        let mut data = String::new();
        for path in files {
            let url = url::Url::from_file_path(path)
                .map_err(|()| PlatformError::Clipboard("Invalid clipboard file path".into()))?;
            data.push_str(url.as_str());
            data.push_str("\r\n");
        }
        self.write_uris(&data)
    }

    fn write_image_file(&self, path: &std::path::Path, png: &[u8]) -> PlatformResult<()> {
        let write = self.image_writer.ok_or_else(|| {
            PlatformError::Clipboard("Screenshot copying requires a GTK desktop".into())
        })?;
        write(image::linux_targets(path, png)?)?;
        *self
            .marker_state
            .lock()
            .expect("lock linux clipboard marker") = None;
        Ok(())
    }

    fn write_marked_file(&self, file: &std::path::Path, marker: &[u8; 16]) -> PlatformResult<()> {
        self.write_uris(&marked_uri(file, marker)?)
    }

    fn owns_marked_file(&self, file: &std::path::Path, marker: &[u8; 16]) -> bool {
        let Ok(expected) = marked_uri(file, marker) else {
            return false;
        };
        let (cmd, args): (&str, &[&str]) = match self.active_backend() {
            Ok(LinuxClipboardBackend::WaylandWlClipboard) => {
                ("wl-paste", &["--no-newline", "--type", "text/uri-list"])
            }
            Ok(LinuxClipboardBackend::X11Xclip) => (
                "xclip",
                &["-selection", "clipboard", "-t", "text/uri-list", "-out"],
            ),
            _ => return false,
        };
        self.runner
            .run(cmd, args, None)
            .is_ok_and(|out| out.success() && out.stdout == expected.as_bytes())
    }

    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> PlatformResult<()> {
        let backend = self.active_backend()?;
        self.write_with_backend(backend, text)?;
        let staged_html = html.filter(|h| !h.is_empty()).map(html_document);
        let mut guard = self
            .marker_state
            .lock()
            .expect("lock linux clipboard marker");
        *guard = marker.map(|bytes| TrackedMarker {
            staged_text: text.to_owned(),
            staged_html,
            token: bytes.to_vec(),
            expected_sequence: None,
        });
        Ok(())
    }

    fn snapshot(&self) -> PlatformResult<ClipboardSnapshot> {
        let text = self.read_text()?;
        let marker = self.read_marker()?;
        let html = if marker.is_some() {
            self.marker_state
                .lock()
                .expect("lock linux clipboard marker")
                .as_ref()
                .and_then(|m| m.staged_html.clone())
        } else {
            None
        };
        Ok(ClipboardSnapshot {
            text,
            html,
            marker,
            sequence: self.sequence_number(),
        })
    }

    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> PlatformResult<()> {
        let text = snapshot.text.as_deref().unwrap_or("");
        self.write_rich_text(text, snapshot.html.as_deref(), snapshot.marker.as_deref())
    }

    fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>> {
        let expected = {
            let guard = self
                .marker_state
                .lock()
                .expect("lock linux clipboard marker");
            guard
                .as_ref()
                .map(|m| (m.staged_text.clone(), m.token.clone()))
        };
        let Some((expected_text, token)) = expected else {
            return Ok(None);
        };
        let current = self.read_text()?;
        let matches_text = if expected_text.is_empty() {
            current.as_deref().is_none_or(str::is_empty)
        } else {
            current.as_deref() == Some(expected_text.as_str())
        };
        if matches_text {
            Ok(Some(token))
        } else {
            // An external copy replaced our staged text; invalidate ownership lease.
            *self
                .marker_state
                .lock()
                .expect("lock linux clipboard marker") = None;
            Ok(None)
        }
    }

    fn sequence_number(&self) -> Option<u64> {
        // Linux Wayland/X11 CLI clipboard utilities do not expose an OS sequence counter (A06-32).
        None
    }
}

// ---------------------------------------------------------------------------
// macOS Clipboard (`pbcopy` / `pbpaste` + `NSPasteboard.changeCount`)
// ---------------------------------------------------------------------------

/// JXA one-liner querying `NSPasteboard.generalPasteboard.changeCount` on macOS.
pub const MACOS_PASTEBOARD_CHANGE_COUNT_JXA: &str =
    "ObjC.import('AppKit'); String($.NSPasteboard.generalPasteboard.changeCount);";

/// macOS clipboard implementation backed by `pbcopy` and `pbpaste` with `NSPasteboard.changeCount`
/// sequence tracking and ownership verification for [`TemporaryClipboard`].
#[derive(Debug)]
pub struct MacOsClipboard<R: CommandRunner> {
    runner: R,
    marker_state: Mutex<Option<TrackedMarker>>,
}

impl MacOsClipboard<SystemCommandRunner> {
    /// Creates a production macOS clipboard using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> MacOsClipboard<R> {
    /// Creates a macOS clipboard backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            marker_state: Mutex::new(None),
        }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }
}

impl<R: CommandRunner> ClipboardPort for MacOsClipboard<R> {
    fn read_text(&self) -> PlatformResult<Option<String>> {
        let out = self
            .runner
            .run("pbpaste", &[], None)
            .map_err(|err| err.into_platform_error("pbpaste"))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(format!(
                "pbpaste failed (code={:?}): {}",
                out.status_code,
                out.stderr_lossy().trim()
            )));
        }
        let text = out.stdout_lossy();
        Ok((!text.is_empty()).then_some(text))
    }

    fn write_image_file(&self, path: &std::path::Path, png: &[u8]) -> PlatformResult<()> {
        let path = image::validate(path, png)?;
        // Keep paths out of the script and transfer binary data through stdin.
        const WRITE: &str = r#"
ObjC.import('AppKit');
function run(args) {
    const item = $.NSPasteboardItem.alloc.init;
    const url = $.NSURL.fileURLWithPath(args[0]).absoluteString;
    const png = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
    if (png.length !== Number(args[1]) ||
        !item.setDataForType(png, 'public.png') ||
        !item.setStringForType(url, 'public.file-url') ||
        !item.setStringForType(args[0], 'public.utf8-plain-text')) throw Error('Cannot stage screenshot');
    const board = $.NSPasteboard.generalPasteboard;
    board.clearContents;
    if (!board.writeObjects($([item]))) throw Error('Cannot copy screenshot');
}"#;
        let out = self
            .runner
            .run(
                "osascript",
                &[
                    "-l",
                    "JavaScript",
                    "-e",
                    WRITE,
                    "--",
                    path,
                    &png.len().to_string(),
                ],
                Some(png),
            )
            .map_err(|err| err.into_platform_error("osascript"))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(out.stderr_lossy()));
        }
        *self
            .marker_state
            .lock()
            .expect("lock macOS clipboard marker") = None;
        Ok(())
    }

    fn write_marked_file(&self, file: &std::path::Path, marker: &[u8; 16]) -> PlatformResult<()> {
        let path = file
            .to_str()
            .filter(|_| file.is_absolute())
            .ok_or_else(|| PlatformError::Clipboard("Invalid clipboard file path".into()))?;
        let token = format!("{:032x}", u128::from_be_bytes(*marker));
        const WRITE: &str = r#"
ObjC.import('AppKit');
function run(args) {
    const item = $.NSPasteboardItem.alloc.init;
    const url = $.NSURL.fileURLWithPath(args[0]).absoluteString;
    if (!item.setStringForType(url, 'public.file-url') ||
        !item.setStringForType(args[1], 'com.openwhisper.paste-marker')) throw Error('Cannot stage PDF');
    const board = $.NSPasteboard.generalPasteboard;
    board.clearContents;
    if (!board.writeObjects($([item]))) throw Error('Cannot write PDF');
}"#;
        let out = self
            .runner
            .run(
                "osascript",
                &["-l", "JavaScript", "-e", WRITE, "--", path, &token],
                None,
            )
            .map_err(|err| err.into_platform_error("osascript"))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(out.stderr_lossy()));
        }
        *self
            .marker_state
            .lock()
            .expect("lock macOS clipboard marker") = None;
        Ok(())
    }

    fn owns_marked_file(&self, _file: &std::path::Path, marker: &[u8; 16]) -> bool {
        const READ: &str = "ObjC.import('AppKit'); ObjC.unwrap($.NSPasteboard.generalPasteboard.stringForType('com.openwhisper.paste-marker'))";
        self.runner
            .run("osascript", &["-l", "JavaScript", "-e", READ], None)
            .is_ok_and(|out| {
                out.success()
                    && out.stdout_lossy().trim() == format!("{:032x}", u128::from_be_bytes(*marker))
            })
    }

    fn write_files(&self, files: &[PathBuf], text: &str) -> PlatformResult<()> {
        if files.len() != 1 || !text.is_empty() {
            return Err(PlatformError::Clipboard(
                "Choose a file or Markdown separately on this desktop".into(),
            ));
        }
        let path = files[0]
            .to_str()
            .filter(|_| files[0].is_absolute())
            .ok_or_else(|| PlatformError::Clipboard("Invalid clipboard file path".into()))?;
        // Pass the file as an argument. Never interpolate pathnames into AppleScript.
        let script =
            "on run argv\nset the clipboard to (POSIX file (item 1 of argv) as alias)\nend run";
        let out = self
            .runner
            .run("osascript", &["-e", script, path], None)
            .map_err(|err| err.into_platform_error("osascript"))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(out.stderr_lossy()));
        }
        *self
            .marker_state
            .lock()
            .expect("lock macOS clipboard marker") = None;
        Ok(())
    }

    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> PlatformResult<()> {
        let out = self
            .runner
            .run("pbcopy", &[], Some(text.as_bytes()))
            .map_err(|err| err.into_platform_error("pbcopy"))?;
        if !out.success() {
            return Err(PlatformError::Clipboard(format!(
                "pbcopy failed (code={:?}): {}",
                out.status_code,
                out.stderr_lossy().trim()
            )));
        }
        let staged_html = html.filter(|h| !h.is_empty()).map(html_document);
        let expected_sequence = if marker.is_some() {
            self.sequence_number()
        } else {
            None
        };
        let mut guard = self
            .marker_state
            .lock()
            .expect("lock macos clipboard marker");
        *guard = marker.map(|bytes| TrackedMarker {
            staged_text: text.to_owned(),
            staged_html,
            token: bytes.to_vec(),
            expected_sequence,
        });
        Ok(())
    }

    fn snapshot(&self) -> PlatformResult<ClipboardSnapshot> {
        let text = self.read_text()?;
        let marker = self.read_marker()?;
        let html = if marker.is_some() {
            self.marker_state
                .lock()
                .expect("lock macos clipboard marker")
                .as_ref()
                .and_then(|m| m.staged_html.clone())
        } else {
            None
        };
        Ok(ClipboardSnapshot {
            text,
            html,
            marker,
            sequence: self.sequence_number(),
        })
    }

    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> PlatformResult<()> {
        let text = snapshot.text.as_deref().unwrap_or("");
        self.write_rich_text(text, snapshot.html.as_deref(), snapshot.marker.as_deref())
    }

    fn read_marker(&self) -> PlatformResult<Option<Vec<u8>>> {
        let expected = {
            let guard = self
                .marker_state
                .lock()
                .expect("lock macos clipboard marker");
            guard
                .as_ref()
                .map(|m| (m.staged_text.clone(), m.token.clone(), m.expected_sequence))
        };
        let Some((expected_text, token, expected_seq)) = expected else {
            return Ok(None);
        };
        // If NSPasteboard.changeCount is available and moved, another app wrote the pasteboard.
        if let Some(seq_at_stage) = expected_seq
            && let Some(seq_now) = self.sequence_number()
            && seq_now != seq_at_stage
        {
            *self
                .marker_state
                .lock()
                .expect("lock macos clipboard marker") = None;
            return Ok(None);
        }
        let current = self.read_text()?;
        let matches_text = if expected_text.is_empty() {
            current.as_deref().is_none_or(str::is_empty)
        } else {
            current.as_deref() == Some(expected_text.as_str())
        };
        if matches_text {
            Ok(Some(token))
        } else {
            *self
                .marker_state
                .lock()
                .expect("lock macos clipboard marker") = None;
            Ok(None)
        }
    }

    fn sequence_number(&self) -> Option<u64> {
        if !self.runner.which("osascript") {
            return None;
        }
        let out = self
            .runner
            .run_with_options(
                "osascript",
                &["-l", "JavaScript", "-e", MACOS_PASTEBOARD_CHANGE_COUNT_JXA],
                None,
                CommandOptions::with_timeout(Duration::from_millis(200)),
            )
            .ok()?;
        if !out.success() {
            return None;
        }
        out.stdout_lossy().trim().parse::<u64>().ok()
    }
}

/// Returns the default OS clipboard implementation.
#[must_use]
pub fn default_clipboard() -> Box<dyn ClipboardPort> {
    #[cfg(windows)]
    {
        Box::new(WindowsClipboard)
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsClipboard::system())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxClipboard::system())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Box::new(StubClipboard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefetch_is_single_use_and_only_valid_for_the_same_clipboard_sequence() {
        let mut tmp = TemporaryClipboard::new(FakeClipboard::with_text("original"));
        let snapshot = ClipboardPrefetch::capture(tmp.port()).unwrap();
        tmp.port().fail_next_snapshot("must not read twice");
        let first = tmp
            .stage_prefetched("one", None, true, Some(snapshot))
            .unwrap()
            .lease
            .unwrap();
        assert!(
            tmp.port().snapshot().is_err(),
            "paste should have reused its prefetch"
        );
        assert!(ClipboardPrefetch::capture(tmp.port()).is_none());
        assert_eq!(tmp.restore_now(&first), RestoreOutcome::Restored);

        let snapshot = ClipboardPrefetch::capture(tmp.port()).unwrap();
        tmp.port()
            .simulate_external_rich_copy("changed", "<b>changed</b>");
        let second = tmp
            .stage_prefetched("two", None, true, Some(snapshot))
            .unwrap()
            .lease
            .unwrap();
        assert_eq!(tmp.restore_now(&first), RestoreOutcome::SkippedChanged);
        assert_eq!(tmp.restore_now(&second), RestoreOutcome::Restored);
        let restored = tmp.port().snapshot().unwrap();
        assert_eq!(restored.text.as_deref(), Some("changed"));
        assert_eq!(restored.html.as_deref(), Some("<b>changed</b>"));
    }

    #[test]
    fn temporary_clipboard_stages_verifies_marker_and_restores_previous_content() {
        let fake = FakeClipboard::with_text("user-secret-snippet");
        let mut temp = TemporaryClipboard::new(fake);

        let staged = temp
            .stage_text("dictated transcript", None, true)
            .expect("stage text");
        assert!(staged.staged);
        assert!(!staged.snapshot_failed);
        let lease = staged
            .lease
            .expect("should return lease for non-blank clipboard");
        assert!(temp.owns_lease(&lease));
        assert_eq!(
            temp.port().read_text().unwrap().as_deref(),
            Some("dictated transcript")
        );

        let outcome = temp.restore_now(&lease);
        assert_eq!(outcome, RestoreOutcome::Restored);
        assert_eq!(
            temp.port().read_text().unwrap().as_deref(),
            Some("user-secret-snippet")
        );
    }

    #[test]
    fn temporary_clipboard_does_not_clobber_external_copy_during_restore_window() {
        let fake = FakeClipboard::with_text("original");
        let mut temp = TemporaryClipboard::new(fake);

        let lease = temp
            .stage_text("dictated", None, true)
            .unwrap()
            .lease
            .expect("lease");

        // User copies something else before delayed restore fires.
        temp.port().simulate_external_copy("newly copied by user");
        assert!(!temp.owns_lease(&lease));

        assert_eq!(temp.restore_now(&lease), RestoreOutcome::SkippedChanged);
        assert_eq!(
            temp.port().read_text().unwrap().as_deref(),
            Some("newly copied by user")
        );
    }

    #[test]
    fn temporary_clipboard_handles_blank_clipboard_and_snapshot_failure_gracefully() {
        // Blank clipboard: writes text without creating a restore lease.
        let mut blank = TemporaryClipboard::new(FakeClipboard::new());
        let res = blank.stage_text("hello", None, true).unwrap();
        assert!(res.staged);
        assert!(res.lease.is_none());
        assert!(!res.snapshot_failed);
        assert_eq!(blank.port().read_text().unwrap().as_deref(), Some("hello"));

        // Snapshot failure: still stages dictation text and reports snapshot_failed = true.
        let fake = FakeClipboard::with_text("existing");
        fake.fail_next_snapshot("clipboard locked");
        let mut failing = TemporaryClipboard::new(fake);
        let res = failing.stage_text("fallback text", None, true).unwrap();
        assert!(res.staged);
        assert!(res.snapshot_failed);
        assert!(res.lease.is_none());
        assert_eq!(
            failing.port().read_text().unwrap().as_deref(),
            Some("fallback text")
        );
    }

    #[test]
    fn temporary_clipboard_reports_restore_failure() {
        let fake = FakeClipboard::with_text("before");
        let mut temp = TemporaryClipboard::new(fake);
        let lease = temp
            .stage_text("during", None, true)
            .unwrap()
            .lease
            .expect("lease");

        temp.port().fail_next_restore("busy");
        assert!(matches!(
            temp.restore_now(&lease),
            RestoreOutcome::Failed(msg) if msg.contains("busy")
        ));
    }

    #[test]
    fn back_to_back_staging_restores_previous_lease_before_snapshotting_again() {
        let fake = FakeClipboard::with_text("original-user-data");
        let mut temp = TemporaryClipboard::new(fake);

        let _lease1 = temp
            .stage_text("first dictation", None, true)
            .unwrap()
            .lease
            .unwrap();
        // Second stage arrives before first restore timer fired: it must restore `original-user-data`
        // first so the second snapshot captures `original-user-data`, NOT `first dictation`!
        let lease2 = temp
            .stage_text("second dictation", None, true)
            .unwrap()
            .lease
            .unwrap();
        assert_eq!(
            temp.port().read_text().unwrap().as_deref(),
            Some("second dictation")
        );

        assert_eq!(temp.restore_now(&lease2), RestoreOutcome::Restored);
        assert_eq!(
            temp.port().read_text().unwrap().as_deref(),
            Some("original-user-data")
        );
    }

    #[test]
    fn marked_attachments_on_wayland_x11_and_macos_require_the_original_token() {
        use crate::command::MockCommandRunner;
        let file = std::env::temp_dir().join("Guide #1.pdf");
        let token = [0x42; 16];
        let uri = marked_uri(&file, &token).unwrap();
        assert!(uri.starts_with("# openwhisper-42424242"));
        assert!(uri.ends_with("/Guide%20%231.pdf\r\n"));
        for (display, writer, reader) in [
            ("WAYLAND_DISPLAY", "wl-copy", "wl-paste"),
            ("DISPLAY", "xclip", "xclip"),
        ] {
            let mock = MockCommandRunner::new()
                .with_env(display, "display")
                .with_tools([writer, reader]);
            mock.push_ok("");
            mock.push_ok(uri.clone());
            mock.push_ok(uri.clone());
            mock.push_ok("file:///another-guide.pdf");
            let clip = LinuxClipboard::new(mock.clone());
            clip.write_marked_file(&file, &token).unwrap();
            assert!(clip.owns_marked_file(&file, &token));
            assert!(!clip.owns_marked_file(&file, &[0; 16]));
            assert!(!clip.owns_marked_file(&file, &token));
            let calls = mock.recorded();
            assert_eq!(calls.len(), 4);
            assert!(
                calls
                    .iter()
                    .all(|call| call.args.iter().any(|s| s == "text/uri-list"))
            );
        }
        let mock = MockCommandRunner::new().with_tools(["osascript"]);
        mock.push_ok("");
        mock.push_ok("42".repeat(16));
        mock.push_ok("another token");
        let clip = MacOsClipboard::new(mock.clone());
        clip.write_marked_file(&file, &token).unwrap();
        assert!(clip.owns_marked_file(&file, &token));
        assert!(!clip.owns_marked_file(&file, &token));
        let calls = mock.recorded();
        assert!(!calls[0].args[3].contains("Guide #1"));
        assert!(calls[0].args[5].ends_with("Guide #1.pdf"));
    }

    #[test]
    fn clipboard_document_backends_do_not_execute_path_text() {
        use crate::command::{CommandOutput, MockCommandRunner};
        let path = std::env::temp_dir().join("My guide #1.pdf");
        let mock = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_tools(["wl-copy", "wl-paste"]);
        mock.set_handler(|prog, args, stdin, _| {
            assert_eq!(prog, "wl-copy");
            assert_eq!(args, ["--type", "text/uri-list"]);
            let text = std::str::from_utf8(stdin.unwrap()).unwrap();
            assert!(text.starts_with("file:///"));
            assert!(text.ends_with("/My%20guide%20%231.pdf\r\n"));
            Ok(CommandOutput::ok(""))
        });
        let linux = LinuxClipboard::new(mock);
        linux.write_files(std::slice::from_ref(&path), "").unwrap();
        assert!(
            linux
                .write_files(std::slice::from_ref(&path), "text")
                .is_err()
        );
        let mock = MockCommandRunner::new().with_tools(["osascript"]);
        mock.set_handler(|prog, args, _, _| {
            assert_eq!(prog, "osascript");
            assert_eq!(args[0], "-e");
            assert!(!args[1].contains("My guide"));
            assert!(args[2].ends_with("My guide #1.pdf"));
            Ok(CommandOutput::ok(""))
        });
        MacOsClipboard::new(mock).write_files(&[path], "").unwrap();
    }

    #[test]
    fn linux_clipboard_selects_wayland_xclip_xsel_and_xwayland_fallbacks() {
        use crate::command::MockCommandRunner;

        // Wayland prefers wl-copy/wl-paste even when xclip and DISPLAY are also present.
        let wl = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_env("DISPLAY", ":0")
            .with_tools(["wl-copy", "wl-paste", "xclip"]);
        assert_eq!(
            LinuxClipboard::new(wl).active_backend().unwrap(),
            LinuxClipboardBackend::WaylandWlClipboard
        );

        // Wayland without wl-clipboard falls back to XWayland xclip when DISPLAY is set.
        let xwayland = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_env("DISPLAY", ":0")
            .with_tool("xclip");
        assert_eq!(
            LinuxClipboard::new(xwayland).active_backend().unwrap(),
            LinuxClipboardBackend::X11Xclip
        );

        // X11 without xclip falls back to xsel.
        let xsel = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tool("xsel");
        assert_eq!(
            LinuxClipboard::new(xsel).active_backend().unwrap(),
            LinuxClipboardBackend::X11Xsel
        );

        // Headless fails cleanly with Unavailable.
        let headless = MockCommandRunner::new().with_tools(["wl-copy", "wl-paste", "xclip"]);
        assert!(matches!(
            LinuxClipboard::new(headless).active_backend(),
            Err(PlatformError::Unavailable(_))
        ));
    }

    #[test]
    fn linux_wayland_clipboard_temporary_stage_verify_and_restore_lifecycle() {
        use crate::command::{CommandOutput, MockCommandRunner};
        use std::sync::Arc;

        let backing = Arc::new(Mutex::new(Some("original-clip".to_owned())));
        let backing_cb = Arc::clone(&backing);

        let mock = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_tools(["wl-copy", "wl-paste"]);
        mock.set_handler(move |prog, args, stdin, opts| match prog {
            "wl-paste" => {
                let guard = backing_cb.lock().unwrap();
                match guard.as_deref() {
                    Some(text) => Ok(CommandOutput::ok(text.as_bytes())),
                    None => Ok(CommandOutput::err(1, "Nothing is copied")),
                }
            }
            "wl-copy" => {
                assert!(opts.detach_stdio, "wl-copy must use detached stdio");
                let mut guard = backing_cb.lock().unwrap();
                if args.contains(&"--clear") {
                    *guard = None;
                } else {
                    *guard = Some(String::from_utf8_lossy(stdin.unwrap_or_default()).into_owned());
                }
                Ok(CommandOutput::ok(""))
            }
            other => panic!("unexpected command {other}"),
        });

        let mut temp = TemporaryClipboard::new(LinuxClipboard::new(mock.clone()));
        let staged = temp.stage_text("dictated words", None, true).unwrap();
        assert!(staged.staged);
        let lease = staged.lease.expect("lease for non-blank clipboard");
        assert_eq!(backing.lock().unwrap().as_deref(), Some("dictated words"));
        assert!(temp.owns_lease(&lease));

        // Restore puts back original content.
        assert_eq!(temp.restore_now(&lease), RestoreOutcome::Restored);
        assert_eq!(backing.lock().unwrap().as_deref(), Some("original-clip"));

        // Foreign copy during restore window prevents clobbering.
        let lease2 = temp
            .stage_text("second dictation", None, true)
            .unwrap()
            .lease
            .unwrap();
        *backing.lock().unwrap() = Some("user-copied-something-else".to_owned());
        assert!(!temp.owns_lease(&lease2));
        assert_eq!(temp.restore_now(&lease2), RestoreOutcome::SkippedChanged);
        assert_eq!(
            backing.lock().unwrap().as_deref(),
            Some("user-copied-something-else")
        );
    }

    #[test]
    fn linux_xclip_and_xsel_build_expected_commands_and_handle_empty_selection() {
        use crate::command::MockCommandRunner;

        let xclip_mock = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tool("xclip");
        let cb = LinuxClipboard::new(xclip_mock.clone());
        xclip_mock.push_err(1, "Error: target STRING not available");
        assert_eq!(cb.read_text().unwrap(), None);

        xclip_mock.push_ok("");
        cb.write_text("hello x11").unwrap();
        let calls = xclip_mock.recorded();
        assert_eq!(calls[0].program, "xclip");
        assert_eq!(calls[0].args, vec!["-selection", "clipboard", "-out"]);
        assert_eq!(calls[1].program, "xclip");
        assert_eq!(calls[1].args, vec!["-selection", "clipboard", "-in"]);
        assert_eq!(calls[1].stdin.as_deref(), Some(b"hello x11".as_slice()));
        assert!(calls[1].detach_stdio);

        let xsel_mock = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tool("xsel");
        let cb_xsel = LinuxClipboard::new(xsel_mock.clone());
        xsel_mock.push_ok("");
        cb_xsel.write_text("").unwrap();
        let xsel_calls = xsel_mock.recorded();
        assert_eq!(xsel_calls[0].args, vec!["--clipboard", "--clear"]);
    }

    #[test]
    fn macos_clipboard_pbcopy_pbpaste_and_temporary_restore_lifecycle() {
        use crate::command::{CommandOutput, MockCommandRunner};
        use std::sync::Arc;

        let backing = Arc::new(Mutex::new(String::from("prior-mac-text")));
        let backing_cb = Arc::clone(&backing);
        let mock = MockCommandRunner::new().with_tools(["pbcopy", "pbpaste"]);
        mock.set_handler(move |prog, _args, stdin, _opts| match prog {
            "pbpaste" => Ok(CommandOutput::ok(backing_cb.lock().unwrap().as_bytes())),
            "pbcopy" => {
                *backing_cb.lock().unwrap() =
                    String::from_utf8_lossy(stdin.unwrap_or_default()).into_owned();
                Ok(CommandOutput::ok(""))
            }
            other => panic!("unexpected macos clipboard cmd {other}"),
        });

        let mut temp = TemporaryClipboard::new(MacOsClipboard::new(mock.clone()));
        let lease = temp
            .stage_text("hello mac", Some("<b>hello mac</b>"), true)
            .unwrap()
            .lease
            .expect("lease");
        assert_eq!(backing.lock().unwrap().as_str(), "hello mac");
        assert!(temp.owns_lease(&lease));
        assert_eq!(temp.restore_now(&lease), RestoreOutcome::Restored);
        assert_eq!(backing.lock().unwrap().as_str(), "prior-mac-text");

        let cmds = mock.recorded();
        assert!(cmds.iter().any(|c| c.program == "pbpaste"));
        assert!(cmds.iter().any(|c| c.program == "pbcopy"));
    }

    #[test]
    #[ignore = "interactive"]
    fn windows_real_clipboard_roundtrip_interactive() {
        #[cfg(windows)]
        {
            let cb = WindowsClipboard;
            let snap = cb.snapshot().expect("snapshot live clipboard");
            cb.write_text("openwhisper-interactive-test")
                .expect("write live clipboard");
            assert_eq!(
                cb.read_text().expect("read live clipboard").as_deref(),
                Some("openwhisper-interactive-test")
            );
            if !snap.is_blank() {
                cb.restore_snapshot(&snap).expect("restore live clipboard");
            }
        }
    }

    #[test]
    #[ignore = "interactive"]
    fn linux_real_clipboard_roundtrip_interactive() {
        let cb = LinuxClipboard::system();
        let snap = cb.snapshot().expect("snapshot live linux clipboard");
        cb.write_text("openwhisper-linux-interactive-test")
            .expect("write live linux clipboard");
        assert_eq!(
            cb.read_text()
                .expect("read live linux clipboard")
                .as_deref(),
            Some("openwhisper-linux-interactive-test")
        );
        if !snap.is_blank() {
            cb.restore_snapshot(&snap)
                .expect("restore live linux clipboard");
        }
    }
}
