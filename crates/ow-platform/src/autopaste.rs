//! Synthetic keystroke injection and target-aware auto-paste engine with safe delayed clipboard
//! restoration.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::clipboard::{
    ClipboardLease, ClipboardPort, ClipboardPrefetch, DEFAULT_RESTORE_DELAY_MS, RestoreOutcome,
    TemporaryClipboard,
};
use crate::command::{
    CommandRunner, LinuxSessionKind, SystemCommandRunner, detect_linux_session, has_x11_display,
};
use crate::error::{PlatformError, PlatformResult};
use crate::focus::{FocusSnapshot, is_terminal};

/// Standard Win32 virtual-key codes used in synthetic paste/copy chords.
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;
pub const VK_INSERT: u16 = 0x2D;
pub const VK_C: u16 = 0x43;
pub const VK_V: u16 = 0x56;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;

/// Poll interval while waiting for user-held hotkey modifiers to release before pasting.
pub const MODIFIER_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Default timeout waiting for hotkey modifiers to release before injecting paste keys.
pub const DEFAULT_MODIFIER_RELEASE_TIMEOUT: Duration = Duration::from_millis(1500);

/// A single low-level keyboard stroke (press or release).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStroke {
    pub vk: u16,
    pub scan: u16,
    pub key_up: bool,
}

/// Builds a 2-key chord `[modifier down, key down, key up, modifier up]` matching `keyboard.send`.
#[must_use]
pub fn chord_strokes<F: Fn(u16) -> u16>(
    modifier_vk: u16,
    key_vk: u16,
    scan_code: F,
) -> [KeyStroke; 4] {
    let mod_scan = scan_code(modifier_vk);
    let key_scan = scan_code(key_vk);
    [
        KeyStroke {
            vk: modifier_vk,
            scan: mod_scan,
            key_up: false,
        },
        KeyStroke {
            vk: key_vk,
            scan: key_scan,
            key_up: false,
        },
        KeyStroke {
            vk: key_vk,
            scan: key_scan,
            key_up: true,
        },
        KeyStroke {
            vk: modifier_vk,
            scan: mod_scan,
            key_up: true,
        },
    ]
}

/// Builds a 3-key chord `[mod1 down, mod2 down, key down, key up, mod2 up, mod1 up]`.
#[must_use]
pub fn two_modifier_chord_strokes<F: Fn(u16) -> u16>(
    mod1_vk: u16,
    mod2_vk: u16,
    key_vk: u16,
    scan_code: F,
) -> [KeyStroke; 6] {
    let m1_scan = scan_code(mod1_vk);
    let m2_scan = scan_code(mod2_vk);
    let key_scan = scan_code(key_vk);
    [
        KeyStroke {
            vk: mod1_vk,
            scan: m1_scan,
            key_up: false,
        },
        KeyStroke {
            vk: mod2_vk,
            scan: m2_scan,
            key_up: false,
        },
        KeyStroke {
            vk: key_vk,
            scan: key_scan,
            key_up: false,
        },
        KeyStroke {
            vk: key_vk,
            scan: key_scan,
            key_up: true,
        },
        KeyStroke {
            vk: mod2_vk,
            scan: m2_scan,
            key_up: true,
        },
        KeyStroke {
            vk: mod1_vk,
            scan: m1_scan,
            key_up: true,
        },
    ]
}

/// Abstract port for synthesizing keyboard chords, typing Unicode text, and probing held modifiers.
pub trait SyntheticKeysPort: Send + Sync {
    /// Check permission before replacing a document or collecting a paste target.
    fn can_send_paste(&self) -> bool {
        true
    }

    /// Sends the platform paste chord (`Ctrl+V` on Windows/Linux, `Cmd+V` on macOS).
    fn send_paste(&self) -> PlatformResult<()>;

    /// Sends the platform copy chord (`Ctrl+C` on Windows/Linux, `Cmd+C` on macOS).
    fn send_copy(&self) -> PlatformResult<()>;

    /// Sends `Ctrl+Shift+V` (commonly required by terminal emulators).
    fn send_ctrl_shift_v(&self) -> PlatformResult<()>;

    /// Sends `Shift+Insert` (classic terminal / X11 paste).
    fn send_shift_insert(&self) -> PlatformResult<()>;

    /// Types text directly via synthetic Unicode keystrokes without touching the clipboard.
    fn type_text(&self, text: &str) -> PlatformResult<()>;

    /// Returns `true` if any physical modifier key (Ctrl, Alt, Shift, Win/Cmd) is currently held.
    fn modifiers_held(&self) -> bool;

    /// Waits up to `timeout` for all physical modifier keys to be released.
    /// Returns `true` if modifiers are released before the deadline, `false` on timeout.
    fn wait_for_modifiers_released(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.modifiers_held() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(MODIFIER_POLL_INTERVAL);
        }
        true
    }
}

/// Action recorded by [`FakeSyntheticKeys`] for test assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedKeyAction {
    Paste,
    Copy,
    CtrlShiftV,
    ShiftInsert,
    TypeText(String),
}

/// Deterministic in-memory fake [`SyntheticKeysPort`] for unit tests.
#[derive(Debug, Default)]
pub struct FakeSyntheticKeys {
    state: Mutex<FakeSyntheticKeysState>,
}

#[derive(Debug, Default)]
struct FakeSyntheticKeysState {
    actions: Vec<RecordedKeyAction>,
    modifiers_held_polls: usize,
    always_held: bool,
    fail_next: Option<String>,
}

impl FakeSyntheticKeys {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures `modifiers_held()` to return `true` for the next `polls` checks before releasing.
    pub fn hold_modifiers_for_polls(&self, polls: usize) {
        let mut guard = self.state.lock().expect("lock fake synthetic keys");
        guard.modifiers_held_polls = polls;
        guard.always_held = false;
    }

    /// Forces `modifiers_held()` to remain `true` indefinitely (to test modifier-wait timeouts).
    pub fn set_modifiers_stuck(&self, stuck: bool) {
        self.state
            .lock()
            .expect("lock fake synthetic keys")
            .always_held = stuck;
    }

    /// Causes the next key injection call to fail with `message`.
    pub fn fail_next(&self, message: impl Into<String>) {
        self.state
            .lock()
            .expect("lock fake synthetic keys")
            .fail_next = Some(message.into());
    }

    /// Returns a snapshot of all recorded key actions in order.
    #[must_use]
    pub fn actions(&self) -> Vec<RecordedKeyAction> {
        self.state
            .lock()
            .expect("lock fake synthetic keys")
            .actions
            .clone()
    }

    pub fn clear_actions(&self) {
        self.state
            .lock()
            .expect("lock fake synthetic keys")
            .actions
            .clear();
    }

    fn record(&self, action: RecordedKeyAction) -> PlatformResult<()> {
        let mut guard = self.state.lock().expect("lock fake synthetic keys");
        if let Some(msg) = guard.fail_next.take() {
            return Err(PlatformError::AutoPaste(msg));
        }
        guard.actions.push(action);
        Ok(())
    }
}

impl SyntheticKeysPort for FakeSyntheticKeys {
    fn send_paste(&self) -> PlatformResult<()> {
        self.record(RecordedKeyAction::Paste)
    }

    fn send_copy(&self) -> PlatformResult<()> {
        self.record(RecordedKeyAction::Copy)
    }

    fn send_ctrl_shift_v(&self) -> PlatformResult<()> {
        self.record(RecordedKeyAction::CtrlShiftV)
    }

    fn send_shift_insert(&self) -> PlatformResult<()> {
        self.record(RecordedKeyAction::ShiftInsert)
    }

    fn type_text(&self, text: &str) -> PlatformResult<()> {
        self.record(RecordedKeyAction::TypeText(text.to_owned()))
    }

    fn modifiers_held(&self) -> bool {
        let mut guard = self.state.lock().expect("lock fake synthetic keys");
        if guard.always_held {
            return true;
        }
        if guard.modifiers_held_polls > 0 {
            guard.modifiers_held_polls -= 1;
            return true;
        }
        false
    }

    fn wait_for_modifiers_released(&self, _timeout: Duration) -> bool {
        // Avoid real wall-clock sleeps in deterministic unit tests.
        let mut guard = self.state.lock().expect("lock fake synthetic keys");
        if guard.always_held {
            return false;
        }
        guard.modifiers_held_polls = 0;
        true
    }
}

/// Strategy used by [`AutoPasteEngine`] to inject dictated text into the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasteMethod {
    #[default]
    ClipboardCtrlV,
    ClipboardCtrlShiftV,
    ClipboardShiftInsert,
    DirectType,
}

/// Configuration controlling auto-paste strategy, terminal safety, and clipboard restoration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoPasteConfig {
    pub default_method: PasteMethod,
    pub terminal_method: PasteMethod,
    pub restore_clipboard: bool,
    pub restore_delay: Duration,
    pub modifier_release_timeout: Duration,
    pub strip_trailing_newlines_in_terminal: bool,
    pub app_overrides: HashMap<String, PasteMethod>,
}

impl Default for AutoPasteConfig {
    fn default() -> Self {
        Self {
            default_method: PasteMethod::ClipboardCtrlV,
            terminal_method: PasteMethod::ClipboardCtrlShiftV,
            restore_clipboard: true,
            restore_delay: Duration::from_millis(DEFAULT_RESTORE_DELAY_MS),
            modifier_release_timeout: DEFAULT_MODIFIER_RELEASE_TIMEOUT,
            strip_trailing_newlines_in_terminal: true,
            app_overrides: HashMap::new(),
        }
    }
}

impl AutoPasteConfig {
    /// Returns the default configuration tailored for `platform` (`"macos"`/`"darwin"` uses
    /// `Cmd+V` even in terminals; Windows and Linux use `Ctrl+Shift+V` in terminals).
    #[must_use]
    pub fn for_platform(platform: &str) -> Self {
        let mut cfg = Self::default();
        if platform.eq_ignore_ascii_case("macos") || platform.eq_ignore_ascii_case("darwin") {
            cfg.terminal_method = PasteMethod::ClipboardCtrlV;
        }
        cfg
    }
}

/// Captured only on successful clipboard paste, before any restore delay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteTiming {
    pub staged_in: Duration,
    pub sent_at: Instant,
}

/// Result of a single [`AutoPasteEngine::paste`] invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteOutcome {
    pub pasted: bool,
    pub timing: Option<PasteTiming>,
    pub method_used: PasteMethod,
    pub delivered_text: String,
    pub clipboard_lease: Option<ClipboardLease>,
    pub restore_delay: Option<Duration>,
    pub snapshot_failed: bool,
    pub modifiers_timed_out: bool,
}

/// Result of running a complete paste + delayed restore lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteAndRestoreOutcome {
    pub paste: PasteOutcome,
    pub restore: Option<RestoreOutcome>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasteRequest {
    RestoreOnError,
    Dictation,
    ReleasedShortcut,
}

/// Orchestrates target-app-aware auto-paste over [`ClipboardPort`] and [`SyntheticKeysPort`].
#[derive(Debug)]
pub struct AutoPasteEngine<C: ClipboardPort, K: SyntheticKeysPort> {
    clipboard: TemporaryClipboard<C>,
    keys: K,
    config: AutoPasteConfig,
}

impl<C: ClipboardPort, K: SyntheticKeysPort> AutoPasteEngine<C, K> {
    #[must_use]
    pub fn new(clipboard: C, keys: K, config: AutoPasteConfig) -> Self {
        Self {
            clipboard: TemporaryClipboard::new(clipboard),
            keys,
            config,
        }
    }

    #[must_use]
    pub fn config(&self) -> &AutoPasteConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: AutoPasteConfig) {
        self.config = config;
    }

    #[must_use]
    pub fn clipboard(&self) -> &TemporaryClipboard<C> {
        &self.clipboard
    }

    #[must_use]
    pub fn keys(&self) -> &K {
        &self.keys
    }

    /// Chooses the paste method for the target application.
    ///
    /// On macOS (`focus.platform == "macos" | "darwin"`), terminals paste with `Cmd+V`
    /// (`PasteMethod::ClipboardCtrlV`) unless overridden explicitly via `app_overrides`.
    /// On Linux and Windows, terminals use `config.terminal_method` (default `Ctrl+Shift+V`).
    #[must_use]
    pub fn select_method(&self, focus: Option<&FocusSnapshot>) -> PasteMethod {
        if let Some(snap) = focus {
            for candidate in [&snap.app_id, &snap.process_name, &snap.app_name] {
                let lower = candidate.trim().to_ascii_lowercase();
                if lower.is_empty() {
                    continue;
                }
                if let Some(&method) = self.config.app_overrides.get(&lower) {
                    return method;
                }
            }
            if is_terminal(snap) {
                let is_macos = snap.platform.eq_ignore_ascii_case("macos")
                    || snap.platform.eq_ignore_ascii_case("darwin");
                if is_macos && self.config.terminal_method == PasteMethod::ClipboardCtrlShiftV {
                    return PasteMethod::ClipboardCtrlV;
                }
                return self.config.terminal_method;
            }
        }
        self.config.default_method
    }

    /// Adapts text for target app safety rules (e.g. stripping trailing newlines in terminals so
    /// dictated text does not execute a shell command unintentionally).
    #[must_use]
    pub fn prepare_text_for_target(&self, text: &str, focus: Option<&FocusSnapshot>) -> String {
        if self.config.strip_trailing_newlines_in_terminal && focus.is_some_and(is_terminal) {
            text.trim_end_matches(['\r', '\n']).to_owned()
        } else {
            text.to_owned()
        }
    }

    /// Executes the paste step and returns any pending [`ClipboardLease`] to restore after
    /// `restore_delay`.
    pub fn paste(
        &mut self,
        text: &str,
        html: Option<&str>,
        focus: Option<&FocusSnapshot>,
    ) -> PlatformResult<PasteOutcome> {
        self.paste_inner(text, html, focus, None, PasteRequest::RestoreOnError)
    }

    /// Dictation leaves the staged words available for manual paste when the
    /// shortcut is blocked. Other callers retain their restore-on-error policy.
    pub fn paste_dictation(
        &mut self,
        text: &str,
        html: Option<&str>,
        focus: Option<&FocusSnapshot>,
        prefetched: Option<ClipboardPrefetch>,
    ) -> PlatformResult<PasteOutcome> {
        self.paste_inner(text, html, focus, prefetched, PasteRequest::Dictation)
    }

    /// The shortcut worker already waited for key-up before resolving the target.
    /// Refuse a newly held modifier rather than pasting into a different context.
    pub fn paste_released_shortcut(
        &mut self,
        text: &str,
        focus: Option<&FocusSnapshot>,
    ) -> PlatformResult<PasteOutcome> {
        self.paste_inner(text, None, focus, None, PasteRequest::ReleasedShortcut)
    }

    fn paste_inner(
        &mut self,
        text: &str,
        html: Option<&str>,
        focus: Option<&FocusSnapshot>,
        prefetched: Option<ClipboardPrefetch>,
        request: PasteRequest,
    ) -> PlatformResult<PasteOutcome> {
        let method = self.select_method(focus);
        let prepared = self.prepare_text_for_target(text, focus);
        if prepared.is_empty() {
            return Ok(PasteOutcome {
                pasted: false,
                timing: None,
                method_used: method,
                delivered_text: prepared,
                clipboard_lease: None,
                restore_delay: None,
                snapshot_failed: false,
                modifiers_timed_out: false,
            });
        }

        let modifiers_timed_out = if request == PasteRequest::ReleasedShortcut {
            if self.keys.modifiers_held() {
                return Err(PlatformError::Hotkey(
                    "Release the shortcut keys before pasting.".into(),
                ));
            }
            false
        } else {
            !self
                .keys
                .wait_for_modifiers_released(self.config.modifier_release_timeout)
        };

        if method == PasteMethod::DirectType {
            self.keys.type_text(&prepared)?;
            return Ok(PasteOutcome {
                pasted: true,
                timing: None,
                method_used: method,
                delivered_text: prepared,
                clipboard_lease: None,
                restore_delay: None,
                snapshot_failed: false,
                modifiers_timed_out,
            });
        }

        // Terminals receive plain text only.
        let html_for_target = if focus.is_some_and(is_terminal) {
            None
        } else {
            html
        };

        let staging = Instant::now();
        let staged = self.clipboard.stage_prefetched(
            &prepared,
            html_for_target,
            self.config.restore_clipboard,
            prefetched,
        )?;

        let staged_in = staging.elapsed();
        let send_result = match method {
            PasteMethod::ClipboardCtrlV => self.keys.send_paste(),
            PasteMethod::ClipboardCtrlShiftV => self.keys.send_ctrl_shift_v(),
            PasteMethod::ClipboardShiftInsert => self.keys.send_shift_insert(),
            PasteMethod::DirectType => unreachable!(),
        };

        if let Err(err) = send_result {
            if request != PasteRequest::RestoreOnError {
                // A lease must still be ours. Without one the permanent copy
                // has already been written, so never write it a second time.
                let copied = match &staged.lease {
                    Some(lease) => self.clipboard.commit_text(lease, &prepared),
                    None => {
                        self.clipboard.port().read_text().ok().flatten().as_deref()
                            == Some(prepared.as_str())
                    }
                };
                if copied {
                    return Ok(PasteOutcome {
                        pasted: false,
                        timing: None,
                        method_used: method,
                        delivered_text: prepared,
                        clipboard_lease: None,
                        restore_delay: None,
                        snapshot_failed: staged.snapshot_failed,
                        modifiers_timed_out,
                    });
                }
            }
            if let Some(lease) = &staged.lease {
                let _ = self.clipboard.restore_now(lease);
            }
            return Err(err);
        }

        let sent_at = Instant::now();
        let restore_delay = staged.lease.as_ref().map(|_| self.config.restore_delay);

        Ok(PasteOutcome {
            pasted: true,
            timing: Some(PasteTiming { staged_in, sent_at }),
            method_used: method,
            delivered_text: prepared,
            clipboard_lease: staged.lease,
            restore_delay,
            snapshot_failed: staged.snapshot_failed,
            modifiers_timed_out,
        })
    }

    /// Completes a delayed clipboard restore for a specific lease returned by [`Self::paste`].
    pub fn complete_restore(&mut self, lease: &ClipboardLease) -> RestoreOutcome {
        self.clipboard.restore_now(lease)
    }

    /// Completes whichever restore lease is currently pending, if any.
    pub fn complete_pending_restore(&mut self) -> Option<RestoreOutcome> {
        self.clipboard.restore_pending()
    }

    /// Executes the full paste -> wait -> restore lifecycle using a caller-supplied delay function.
    /// Production callers pass `std::thread::sleep` (off the UI thread); tests can pass a no-op or
    /// hook that simulates an external clipboard copy during the delay window.
    pub fn paste_and_restore_with_delay<F>(
        &mut self,
        text: &str,
        html: Option<&str>,
        focus: Option<&FocusSnapshot>,
        delay_fn: F,
    ) -> PlatformResult<PasteAndRestoreOutcome>
    where
        F: FnOnce(Duration),
    {
        let paste = self.paste(text, html, focus)?;
        let restore = if let Some(lease) = &paste.clipboard_lease {
            if let Some(delay) = paste.restore_delay {
                delay_fn(delay);
            }
            Some(self.clipboard.restore_now(lease))
        } else {
            None
        };
        Ok(PasteAndRestoreOutcome { paste, restore })
    }
}

/// Portable stub synthetic keys implementation for unsupported platforms.
#[derive(Debug, Default, Clone)]
pub struct StubSyntheticKeys;

impl SyntheticKeysPort for StubSyntheticKeys {
    fn send_paste(&self) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Synthetic key injection is unavailable on this platform.".to_owned(),
        ))
    }
    fn send_copy(&self) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Synthetic key injection is unavailable on this platform.".to_owned(),
        ))
    }
    fn send_ctrl_shift_v(&self) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Synthetic key injection is unavailable on this platform.".to_owned(),
        ))
    }
    fn send_shift_insert(&self) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Synthetic key injection is unavailable on this platform.".to_owned(),
        ))
    }
    fn type_text(&self, _text: &str) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Synthetic key injection is unavailable on this platform.".to_owned(),
        ))
    }
    fn modifiers_held(&self) -> bool {
        false
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    };

    use super::{
        KeyStroke, SyntheticKeysPort, VK_C, VK_CONTROL, VK_INSERT, VK_LWIN, VK_MENU, VK_RWIN,
        VK_SHIFT, VK_V, chord_strokes, two_modifier_chord_strokes,
    };
    use crate::error::{PlatformError, PlatformResult};
    use crate::hotkeys::SYNTHETIC_INPUT_TAG;

    fn scan_code(vk: u16) -> u16 {
        // SAFETY: `MapVirtualKeyW` is a pure read-only Win32 lookup.
        unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) as u16 }
    }

    fn key_down(vk: u16) -> bool {
        // SAFETY: `GetAsyncKeyState` is a read-only Win32 query.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
    }

    fn build_keyboard_input(vk: u16, scan: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: SYNTHETIC_INPUT_TAG,
                },
            },
        }
    }

    fn send_inputs(inputs: &[INPUT]) -> PlatformResult<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        // SAFETY: `inputs` is a contiguous valid slice of `INPUT` structs sized by `size_of::<INPUT>()`.
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent == 0 {
            return Err(PlatformError::AutoPaste(
                "Win32 SendInput accepted 0 events (target window may be elevated)".to_owned(),
            ));
        }
        Ok(())
    }

    fn send_strokes(strokes: &[KeyStroke]) -> PlatformResult<()> {
        let inputs: Vec<INPUT> = strokes
            .iter()
            .map(|s| build_keyboard_input(s.vk, s.scan, if s.key_up { KEYEVENTF_KEYUP } else { 0 }))
            .collect();
        send_inputs(&inputs)
    }

    /// Real Windows `SendInput` synthetic key driver tagged with [`SYNTHETIC_INPUT_TAG`].
    #[derive(Debug, Default, Clone, Copy)]
    pub struct WindowsSyntheticKeys;

    impl SyntheticKeysPort for WindowsSyntheticKeys {
        fn send_paste(&self) -> PlatformResult<()> {
            let strokes = chord_strokes(VK_CONTROL, VK_V, scan_code);
            send_strokes(&strokes)
        }

        fn send_copy(&self) -> PlatformResult<()> {
            let strokes = chord_strokes(VK_CONTROL, VK_C, scan_code);
            send_strokes(&strokes)
        }

        fn send_ctrl_shift_v(&self) -> PlatformResult<()> {
            let strokes = two_modifier_chord_strokes(VK_CONTROL, VK_SHIFT, VK_V, scan_code);
            send_strokes(&strokes)
        }

        fn send_shift_insert(&self) -> PlatformResult<()> {
            let strokes = chord_strokes(VK_SHIFT, VK_INSERT, scan_code);
            send_strokes(&strokes)
        }

        fn type_text(&self, text: &str) -> PlatformResult<()> {
            let mut inputs = Vec::with_capacity(text.len() * 2);
            for unit in text.encode_utf16() {
                inputs.push(build_keyboard_input(0, unit, KEYEVENTF_UNICODE));
                inputs.push(build_keyboard_input(
                    0,
                    unit,
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                ));
            }
            send_inputs(&inputs)
        }

        fn modifiers_held(&self) -> bool {
            key_down(VK_CONTROL)
                || key_down(VK_MENU)
                || key_down(VK_SHIFT)
                || key_down(VK_LWIN)
                || key_down(VK_RWIN)
        }
    }
}

#[cfg(windows)]
pub use win32::WindowsSyntheticKeys;

// ---------------------------------------------------------------------------
// Linux Synthetic Keys (`wtype` / `ydotool` / `xdotool`)
// ---------------------------------------------------------------------------

/// Default blind settle sleep on Linux where global physical modifier state is not directly
/// queryable (matches `docs/port/map/a06-hotkeys-paste-focus.md` A06-29: `_BLIND_WAIT_S = 0.15`).
pub const LINUX_BLIND_MODIFIER_WAIT: Duration = Duration::from_millis(150);

/// Active Linux synthetic keyboard driver chosen for the current desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxKeysBackend {
    /// Wayland virtual-keyboard protocol (`wtype`).
    Wtype,
    /// Linux uinput synthetic input daemon (`ydotool`, works on Wayland and X11).
    Ydotool,
    /// X11 synthetic input (`xdotool`).
    Xdotool,
}

fn select_linux_keys_backend(runner: &dyn CommandRunner) -> PlatformResult<LinuxKeysBackend> {
    let has_wtype = runner.which("wtype");
    let has_ydotool = runner.which("ydotool");
    let has_xdotool = runner.which("xdotool");

    match detect_linux_session(runner) {
        LinuxSessionKind::Hyprland | LinuxSessionKind::Wayland => {
            if has_wtype {
                return Ok(LinuxKeysBackend::Wtype);
            }
            if has_ydotool {
                return Ok(LinuxKeysBackend::Ydotool);
            }
            if has_x11_display(runner) && has_xdotool {
                return Ok(LinuxKeysBackend::Xdotool);
            }
            Err(PlatformError::Unavailable(
                "This Wayland desktop requires wtype or ydotool for RustyWhisper auto-paste."
                    .to_owned(),
            ))
        }
        LinuxSessionKind::X11 => {
            if has_xdotool {
                return Ok(LinuxKeysBackend::Xdotool);
            }
            if has_ydotool {
                return Ok(LinuxKeysBackend::Ydotool);
            }
            Err(PlatformError::Unavailable(
                "X11 auto-paste requires xdotool or ydotool.".to_owned(),
            ))
        }
        LinuxSessionKind::Headless => Err(PlatformError::Unavailable(
            "No Wayland or X11 display session detected for synthetic key injection.".to_owned(),
        )),
    }
}

/// Linux synthetic keystroke driver supporting Wayland (`wtype`), uinput (`ydotool`), and X11
/// (`xdotool`) with session-aware backend selection.
#[derive(Debug)]
pub struct LinuxSyntheticKeys<R: CommandRunner> {
    runner: R,
    blind_modifier_wait: Duration,
}

impl LinuxSyntheticKeys<SystemCommandRunner> {
    /// Creates a production Linux synthetic keys driver using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> LinuxSyntheticKeys<R> {
    /// Creates a Linux synthetic keys driver backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            blind_modifier_wait: LINUX_BLIND_MODIFIER_WAIT,
        }
    }

    /// Overrides the blind modifier release settle sleep (set to `Duration::ZERO` in unit tests).
    #[must_use]
    pub const fn with_blind_modifier_wait(mut self, wait: Duration) -> Self {
        self.blind_modifier_wait = wait;
        self
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    /// Resolves which synthetic key tool will be invoked for the current session.
    pub fn active_backend(&self) -> PlatformResult<LinuxKeysBackend> {
        select_linux_keys_backend(&self.runner)
    }

    fn run_checked(&self, program: &str, args: &[&str]) -> PlatformResult<()> {
        let out = self
            .runner
            .run(program, args, None)
            .map_err(|err| err.into_platform_error("synthetic_keys"))?;
        if !out.success() {
            return Err(PlatformError::AutoPaste(format!(
                "{program} failed (code={:?}): {}",
                out.status_code,
                out.stderr_lossy().trim()
            )));
        }
        Ok(())
    }
}

impl<R: CommandRunner> SyntheticKeysPort for LinuxSyntheticKeys<R> {
    fn send_paste(&self) -> PlatformResult<()> {
        match self.active_backend()? {
            LinuxKeysBackend::Wtype => {
                self.run_checked("wtype", &["-M", "ctrl", "-k", "v", "-m", "ctrl"])
            }
            // Linux evdev keycodes: KEY_LEFTCTRL=29, KEY_V=47
            LinuxKeysBackend::Ydotool => {
                self.run_checked("ydotool", &["key", "29:1", "47:1", "47:0", "29:0"])
            }
            LinuxKeysBackend::Xdotool => {
                self.run_checked("xdotool", &["key", "--clearmodifiers", "ctrl+v"])
            }
        }
    }

    fn send_copy(&self) -> PlatformResult<()> {
        match self.active_backend()? {
            LinuxKeysBackend::Wtype => {
                self.run_checked("wtype", &["-M", "ctrl", "-k", "c", "-m", "ctrl"])
            }
            // Linux evdev keycodes: KEY_LEFTCTRL=29, KEY_C=46
            LinuxKeysBackend::Ydotool => {
                self.run_checked("ydotool", &["key", "29:1", "46:1", "46:0", "29:0"])
            }
            LinuxKeysBackend::Xdotool => {
                self.run_checked("xdotool", &["key", "--clearmodifiers", "ctrl+c"])
            }
        }
    }

    fn send_ctrl_shift_v(&self) -> PlatformResult<()> {
        match self.active_backend()? {
            LinuxKeysBackend::Wtype => self.run_checked(
                "wtype",
                &[
                    "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl",
                ],
            ),
            // Linux evdev keycodes: KEY_LEFTCTRL=29, KEY_LEFTSHIFT=42, KEY_V=47
            LinuxKeysBackend::Ydotool => self.run_checked(
                "ydotool",
                &["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
            ),
            LinuxKeysBackend::Xdotool => {
                self.run_checked("xdotool", &["key", "--clearmodifiers", "ctrl+shift+v"])
            }
        }
    }

    fn send_shift_insert(&self) -> PlatformResult<()> {
        match self.active_backend()? {
            LinuxKeysBackend::Wtype => {
                self.run_checked("wtype", &["-M", "shift", "-k", "Insert", "-m", "shift"])
            }
            // Linux evdev keycodes: KEY_LEFTSHIFT=42, KEY_INSERT=110
            LinuxKeysBackend::Ydotool => {
                self.run_checked("ydotool", &["key", "42:1", "110:1", "110:0", "42:0"])
            }
            LinuxKeysBackend::Xdotool => {
                self.run_checked("xdotool", &["key", "--clearmodifiers", "shift+Insert"])
            }
        }
    }

    fn type_text(&self, text: &str) -> PlatformResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        match self.active_backend()? {
            LinuxKeysBackend::Wtype => self.run_checked("wtype", &["--", text]),
            LinuxKeysBackend::Ydotool => self.run_checked("ydotool", &["type", "--", text]),
            LinuxKeysBackend::Xdotool => {
                self.run_checked("xdotool", &["type", "--clearmodifiers", "--", text])
            }
        }
    }

    fn modifiers_held(&self) -> bool {
        false
    }

    fn wait_for_modifiers_released(&self, timeout: Duration) -> bool {
        // Per A06-29: where Linux cannot poll physical key state directly, wait up to 150 ms
        // for hotkey modifiers to lift and treat them as released.
        let wait = self.blind_modifier_wait.min(timeout);
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        true
    }
}

// ---------------------------------------------------------------------------
// macOS Synthetic Keys (`osascript` + CoreGraphics `CGEvent`)
// ---------------------------------------------------------------------------

/// macOS virtual keycodes used in synthetic paste/copy chords.
pub const MACOS_VK_ANSI_C: u16 = 8;
pub const MACOS_VK_ANSI_V: u16 = 9;
pub const MACOS_VK_HELP_INSERT: u16 = 114;

/// CoreGraphics `CGEventFlags` bitmasks for modifier chords.
pub const CG_FLAG_SHIFT: u64 = 0x0002_0000;
pub const CG_FLAG_CONTROL: u64 = 0x0004_0000;
pub const CG_FLAG_COMMAND: u64 = 0x0010_0000;

/// Builds a JXA script posting a CoreGraphics `CGEvent` keyboard press+release chord.
#[must_use]
pub fn macos_cgevent_chord_jxa(virtual_keycode: u16, cg_flags: u64) -> String {
    format!(
        "ObjC.import('CoreGraphics');\n\
         var src = $.CGEventSourceCreate($.kCGEventSourceStateHIDSystemState);\n\
         var down = $.CGEventCreateKeyboardEvent(src, {virtual_keycode}, true);\n\
         $.CGEventSetFlags(down, {cg_flags});\n\
         var up = $.CGEventCreateKeyboardEvent(src, {virtual_keycode}, false);\n\
         $.CGEventSetFlags(up, {cg_flags});\n\
         $.CGEventPost($.kCGHIDEventTap, down);\n\
         $.CGEventPost($.kCGHIDEventTap, up);"
    )
}

/// JXA script typing `argv[0]` via `System Events` keystroke without interpolating text into code.
pub const MACOS_TYPE_TEXT_JXA: &str = r#"function run(argv) {
  var text = argv.length > 0 ? String(argv[0]) : "";
  if (text.length === 0) { return; }
  var se = Application("System Events");
  se.keystroke(text);
}"#;

/// JXA script querying whether Command, Control, Option, or Shift is currently held.
pub const MACOS_MODIFIERS_HELD_JXA: &str = r#"ObjC.import('CoreGraphics');
var flags = Number($.CGEventSourceFlagsState($.kCGEventSourceStateCombinedSessionState));
var mask = 0x00020000 | 0x00040000 | 0x00080000 | 0x00100000;
String((flags & mask) !== 0);"#;

fn is_macos_accessibility_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("not allowed assistive access")
        || lower.contains("1002")
        || lower.contains("accessibility")
}

/// macOS synthetic keystroke driver using `osascript -l JavaScript` (`CoreGraphics` `CGEvent`)
/// for `Cmd+V`, `Cmd+C`, `Ctrl+Shift+V`, `Shift+Insert`, and direct Unicode typing.
#[derive(Debug)]
pub struct MacOsSyntheticKeys<R: CommandRunner> {
    runner: R,
}

impl MacOsSyntheticKeys<SystemCommandRunner> {
    /// Creates a production macOS synthetic keys driver using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> MacOsSyntheticKeys<R> {
    /// Creates a macOS synthetic keys driver backed by an injectable [`CommandRunner`].
    #[must_use]
    pub fn new(runner: R) -> Self {
        Self { runner }
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn run_jxa(&self, script: &str, extra_args: &[&str]) -> PlatformResult<String> {
        let mut args = vec!["-l", "JavaScript", "-e", script];
        if !extra_args.is_empty() {
            args.push("--");
            args.extend_from_slice(extra_args);
        }
        let out = self
            .runner
            .run("osascript", &args, None)
            .map_err(|err| err.into_platform_error("osascript CGEvent"))?;
        if !out.success() {
            let stderr = out.stderr_lossy();
            if is_macos_accessibility_error(&stderr) {
                return Err(PlatformError::AutoPaste(
                    "macOS auto-paste requires Accessibility permission in System Settings -> Privacy & Security -> Accessibility."
                        .to_owned(),
                ));
            }
            return Err(PlatformError::AutoPaste(format!(
                "osascript failed (code={:?}): {}",
                out.status_code,
                stderr.trim()
            )));
        }
        Ok(out.stdout_lossy())
    }
}

impl<R: CommandRunner> SyntheticKeysPort for MacOsSyntheticKeys<R> {
    fn can_send_paste(&self) -> bool {
        self.run_jxa(crate::hotkeys::MACOS_ACCESSIBILITY_TRUST_JXA, &[])
            .is_ok_and(|out| out.trim().eq_ignore_ascii_case("true"))
    }

    fn send_paste(&self) -> PlatformResult<()> {
        let script = macos_cgevent_chord_jxa(MACOS_VK_ANSI_V, CG_FLAG_COMMAND);
        self.run_jxa(&script, &[]).map(|_| ())
    }

    fn send_copy(&self) -> PlatformResult<()> {
        let script = macos_cgevent_chord_jxa(MACOS_VK_ANSI_C, CG_FLAG_COMMAND);
        self.run_jxa(&script, &[]).map(|_| ())
    }

    fn send_ctrl_shift_v(&self) -> PlatformResult<()> {
        let script = macos_cgevent_chord_jxa(MACOS_VK_ANSI_V, CG_FLAG_CONTROL | CG_FLAG_SHIFT);
        self.run_jxa(&script, &[]).map(|_| ())
    }

    fn send_shift_insert(&self) -> PlatformResult<()> {
        let script = macos_cgevent_chord_jxa(MACOS_VK_HELP_INSERT, CG_FLAG_SHIFT);
        self.run_jxa(&script, &[]).map(|_| ())
    }

    fn type_text(&self, text: &str) -> PlatformResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.run_jxa(MACOS_TYPE_TEXT_JXA, &[text]).map(|_| ())
    }

    fn modifiers_held(&self) -> bool {
        self.run_jxa(MACOS_MODIFIERS_HELD_JXA, &[])
            .is_ok_and(|out| out.trim().eq_ignore_ascii_case("true"))
    }
}

/// Returns the default OS synthetic keys driver.
#[must_use]
pub fn default_synthetic_keys() -> Box<dyn SyntheticKeysPort> {
    #[cfg(windows)]
    {
        Box::new(WindowsSyntheticKeys)
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsSyntheticKeys::system())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxSyntheticKeys::system())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Box::new(StubSyntheticKeys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::FakeClipboard;
    use crate::focus::{AppKind, AppSurface};

    fn snapshot_for(app_id: &str, kind: AppKind, surface: AppSurface) -> FocusSnapshot {
        FocusSnapshot {
            process_name: app_id.to_owned(),
            app_id: app_id.to_owned(),
            app_name: app_id.to_owned(),
            app_kind: kind,
            surface,
            ..Default::default()
        }
    }

    #[test]
    fn chord_strokes_follow_modifier_down_key_down_key_up_modifier_up_order() {
        let strokes = chord_strokes(VK_CONTROL, VK_V, |vk| vk + 100);
        assert_eq!(
            strokes,
            [
                KeyStroke {
                    vk: VK_CONTROL,
                    scan: VK_CONTROL + 100,
                    key_up: false
                },
                KeyStroke {
                    vk: VK_V,
                    scan: VK_V + 100,
                    key_up: false
                },
                KeyStroke {
                    vk: VK_V,
                    scan: VK_V + 100,
                    key_up: true
                },
                KeyStroke {
                    vk: VK_CONTROL,
                    scan: VK_CONTROL + 100,
                    key_up: true
                },
            ]
        );
    }

    #[test]
    fn autopaste_clipboard_save_paste_and_delayed_restore_lifecycle() {
        let clipboard = FakeClipboard::with_text("keep-me");
        let keys = FakeSyntheticKeys::new();
        let mut engine = AutoPasteEngine::new(clipboard, keys, AutoPasteConfig::default());

        let browser = snapshot_for("chrome.exe", AppKind::Browser, AppSurface::Text);
        let mut observed_delay = None;
        let mut restore_started = None;
        let full = engine
            .paste_and_restore_with_delay(
                "Hello world",
                Some("<b>Hello world</b>"),
                Some(&browser),
                |delay| {
                    restore_started = Some(Instant::now());
                    observed_delay = Some(delay);
                },
            )
            .expect("paste and restore");

        assert!(full.paste.pasted);
        assert!(full.paste.timing.unwrap().sent_at <= restore_started.unwrap());
        assert_eq!(full.paste.method_used, PasteMethod::ClipboardCtrlV);
        assert_eq!(
            observed_delay,
            Some(Duration::from_millis(DEFAULT_RESTORE_DELAY_MS))
        );
        assert_eq!(full.restore, Some(RestoreOutcome::Restored));
        assert_eq!(engine.keys().actions(), vec![RecordedKeyAction::Paste]);
        // Original clipboard content is back!
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("keep-me")
        );
    }

    #[test]
    fn autopaste_terminal_uses_ctrl_shift_v_and_strips_trailing_newlines() {
        let clipboard = FakeClipboard::with_text("prior");
        let keys = FakeSyntheticKeys::new();
        let mut engine = AutoPasteEngine::new(clipboard, keys, AutoPasteConfig::default());

        let terminal = snapshot_for(
            "windowsterminal.exe",
            AppKind::Terminal,
            AppSurface::Terminal,
        );
        let outcome = engine
            .paste("git status\r\n", Some("<p>git status</p>"), Some(&terminal))
            .expect("terminal paste");

        assert!(outcome.pasted);
        assert_eq!(outcome.method_used, PasteMethod::ClipboardCtrlShiftV);
        assert_eq!(outcome.delivered_text, "git status");
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("git status")
        );
        assert_eq!(engine.keys().actions(), vec![RecordedKeyAction::CtrlShiftV]);

        let restore = engine.complete_pending_restore();
        assert_eq!(restore, Some(RestoreOutcome::Restored));
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("prior")
        );
    }

    #[test]
    fn autopaste_direct_type_override_bypasses_clipboard() {
        let clipboard = FakeClipboard::with_text("untouched");
        let keys = FakeSyntheticKeys::new();
        let mut config = AutoPasteConfig::default();
        config
            .app_overrides
            .insert("notepad.exe".to_owned(), PasteMethod::DirectType);
        let mut engine = AutoPasteEngine::new(clipboard, keys, config);

        let notepad = snapshot_for("notepad.exe", AppKind::Document, AppSurface::Text);
        let outcome = engine
            .paste("typed directly", None, Some(&notepad))
            .expect("direct type");

        assert!(outcome.pasted);
        assert_eq!(outcome.method_used, PasteMethod::DirectType);
        assert!(outcome.clipboard_lease.is_none());
        assert_eq!(
            engine.keys().actions(),
            vec![RecordedKeyAction::TypeText("typed directly".to_owned())]
        );
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("untouched")
        );
    }

    #[test]
    fn blocked_dictation_keeps_rich_text_for_manual_paste_without_a_timer() {
        for restore_clipboard in [true, false] {
            let clipboard = FakeClipboard::with_text("old");
            let keys = FakeSyntheticKeys::new();
            keys.fail_next("blocked");
            let mut engine = AutoPasteEngine::new(
                clipboard,
                keys,
                AutoPasteConfig {
                    restore_clipboard,
                    ..Default::default()
                },
            );
            let result = engine
                .paste_dictation("dictated", Some("<b>dictated</b>"), None, None)
                .unwrap();
            assert!(!result.pasted);
            assert!(result.timing.is_none() && result.clipboard_lease.is_none());
            assert!(engine.complete_pending_restore().is_none());
            let clip = engine.clipboard().port().snapshot().unwrap();
            assert!(clip.marker.is_none());
            assert_eq!(clip.text.as_deref(), Some("dictated"));
            assert_eq!(clip.html.as_deref(), Some("<b>dictated</b>"));
        }
    }

    #[test]
    fn autopaste_restores_immediately_when_key_injection_fails() {
        let clipboard = FakeClipboard::with_text("safe-original");
        let keys = FakeSyntheticKeys::new();
        keys.fail_next("target window is elevated");
        let mut engine = AutoPasteEngine::new(clipboard, keys, AutoPasteConfig::default());

        let err = engine.paste("dictated", None, None);
        assert!(err.is_err());
        // Original clipboard was restored immediately upon SendInput failure.
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("safe-original")
        );
    }

    #[test]
    fn autopaste_skips_restore_if_user_copied_something_else_before_delay_elapsed() {
        let clipboard = FakeClipboard::with_text("old-clip");
        let keys = FakeSyntheticKeys::new();
        let mut engine = AutoPasteEngine::new(clipboard, keys, AutoPasteConfig::default());

        let outcome = engine.paste("dictated", None, None).unwrap();
        let lease = outcome.clipboard_lease.expect("lease");

        // User copies a password or URL before the 250ms timer fires.
        engine
            .clipboard()
            .port()
            .simulate_external_copy("https://example.com");

        assert_eq!(
            engine.complete_restore(&lease),
            RestoreOutcome::SkippedChanged
        );
        assert_eq!(
            engine.clipboard().port().read_text().unwrap().as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn autopaste_handles_empty_text_shift_insert_override_and_modifier_timeout() {
        let clipboard = FakeClipboard::with_text("unchanged");
        let keys = FakeSyntheticKeys::new();
        keys.set_modifiers_stuck(true);
        let mut config = AutoPasteConfig::default();
        config
            .app_overrides
            .insert("mintty.exe".to_owned(), PasteMethod::ClipboardShiftInsert);
        let mut engine = AutoPasteEngine::new(clipboard, keys, config);

        // Empty text does not touch clipboard or keys.
        let empty = engine.paste("", None, None).unwrap();
        assert!(!empty.pasted);
        assert!(engine.keys().actions().is_empty());

        // Shift+Insert override with stuck modifiers reports modifiers_timed_out = true and pastes.
        let mintty = snapshot_for("mintty.exe", AppKind::Terminal, AppSurface::Terminal);
        let out = engine.paste("ls -la\n", None, Some(&mintty)).unwrap();
        assert!(out.pasted);
        assert!(out.modifiers_timed_out);
        assert_eq!(out.method_used, PasteMethod::ClipboardShiftInsert);
        assert_eq!(out.delivered_text, "ls -la");
        assert_eq!(
            engine.keys().actions(),
            vec![RecordedKeyAction::ShiftInsert]
        );
    }

    #[test]
    fn linux_synthetic_keys_selects_backend_and_builds_wtype_ydotool_xdotool_commands() {
        use crate::command::MockCommandRunner;

        // 1. Wayland prefers wtype over ydotool/xdotool.
        let wl = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_env("DISPLAY", ":0")
            .with_tools(["wtype", "ydotool", "xdotool"]);
        let keys_wl = LinuxSyntheticKeys::new(wl.clone()).with_blind_modifier_wait(Duration::ZERO);
        assert_eq!(keys_wl.active_backend().unwrap(), LinuxKeysBackend::Wtype);

        for _ in 0..5 {
            wl.push_ok("");
        }
        keys_wl.send_paste().unwrap();
        keys_wl.send_copy().unwrap();
        keys_wl.send_ctrl_shift_v().unwrap();
        keys_wl.send_shift_insert().unwrap();
        keys_wl.type_text("-hello").unwrap();
        let calls = wl.recorded();
        assert_eq!(calls[0].args, vec!["-M", "ctrl", "-k", "v", "-m", "ctrl"]);
        assert_eq!(calls[1].args, vec!["-M", "ctrl", "-k", "c", "-m", "ctrl"]);
        assert_eq!(
            calls[2].args,
            vec![
                "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"
            ]
        );
        assert_eq!(
            calls[3].args,
            vec!["-M", "shift", "-k", "Insert", "-m", "shift"]
        );
        assert_eq!(calls[4].args, vec!["--", "-hello"]);

        // 2. Wayland without wtype falls back to ydotool.
        let yd = MockCommandRunner::new()
            .with_env("HYPRLAND_INSTANCE_SIGNATURE", "sig")
            .with_tool("ydotool");
        let keys_yd = LinuxSyntheticKeys::new(yd.clone()).with_blind_modifier_wait(Duration::ZERO);
        assert_eq!(keys_yd.active_backend().unwrap(), LinuxKeysBackend::Ydotool);
        yd.push_ok("");
        yd.push_ok("");
        keys_yd.send_ctrl_shift_v().unwrap();
        keys_yd.type_text("echo hi").unwrap();
        let yd_calls = yd.recorded();
        assert_eq!(
            yd_calls[0].args,
            vec!["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
        );
        assert_eq!(yd_calls[1].args, vec!["type", "--", "echo hi"]);

        // 3. X11 prefers xdotool.
        let x11 = MockCommandRunner::new()
            .with_env("DISPLAY", ":0")
            .with_tools(["xdotool", "ydotool"]);
        let keys_x11 =
            LinuxSyntheticKeys::new(x11.clone()).with_blind_modifier_wait(Duration::ZERO);
        assert_eq!(
            keys_x11.active_backend().unwrap(),
            LinuxKeysBackend::Xdotool
        );
        x11.push_ok("");
        x11.push_ok("");
        keys_x11.send_paste().unwrap();
        keys_x11.type_text("hi").unwrap();
        let x_calls = x11.recorded();
        assert_eq!(x_calls[0].args, vec!["key", "--clearmodifiers", "ctrl+v"]);
        assert_eq!(
            x_calls[1].args,
            vec!["type", "--clearmodifiers", "--", "hi"]
        );

        // 4. Headless returns Unavailable.
        let headless = MockCommandRunner::new().with_tool("xdotool");
        assert!(matches!(
            LinuxSyntheticKeys::new(headless).active_backend(),
            Err(PlatformError::Unavailable(_))
        ));
    }

    #[test]
    fn macos_synthetic_keys_uses_cgevent_cmd_v_for_terminals_and_detects_accessibility_denial() {
        use crate::command::MockCommandRunner;

        let mock = MockCommandRunner::new().with_tool("osascript");
        let keys = MacOsSyntheticKeys::new(mock.clone());
        let clipboard = FakeClipboard::with_text("keep-mac");
        let mut engine = AutoPasteEngine::new(clipboard, keys, AutoPasteConfig::default());

        // macOS Terminal snapshot (`platform == "macos"`) uses Cmd+V (`ClipboardCtrlV`), not Ctrl+Shift+V.
        let mac_terminal = FocusSnapshot {
            process_name: "Terminal".to_owned(),
            app_id: "com.apple.terminal".to_owned(),
            app_name: "Terminal".to_owned(),
            app_kind: AppKind::Terminal,
            surface: AppSurface::Terminal,
            platform: "macos".to_owned(),
            ..Default::default()
        };
        mock.push_ok("false\n"); // modifiers_held
        mock.push_ok(""); // send_paste (Cmd+V)
        let outcome = engine
            .paste("git diff\n", None, Some(&mac_terminal))
            .expect("macOS terminal paste");
        assert_eq!(outcome.method_used, PasteMethod::ClipboardCtrlV);
        assert_eq!(outcome.delivered_text, "git diff");
        let calls = mock.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].program, "osascript");
        assert!(calls[1].args[3].contains("CGEventCreateKeyboardEvent(src, 9, true)"));
        assert!(calls[1].args[3].contains(&CG_FLAG_COMMAND.to_string()));

        // Linux terminal snapshot (`platform == "linux"`) still uses Ctrl+Shift+V.
        let linux_terminal = FocusSnapshot {
            process_name: "kitty".to_owned(),
            app_id: "kitty".to_owned(),
            app_name: "Kitty".to_owned(),
            app_kind: AppKind::Terminal,
            surface: AppSurface::Terminal,
            platform: "linux".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            engine.select_method(Some(&linux_terminal)),
            PasteMethod::ClipboardCtrlShiftV
        );

        // `type_text` passes payload after `--` argv separator without code interpolation.
        mock.clear_recorded();
        mock.push_ok("");
        engine
            .keys()
            .type_text("quote \" and $var")
            .expect("type text");
        let t_calls = mock.recorded();
        assert_eq!(
            t_calls[0].args.last().map(String::as_str),
            Some("quote \" and $var")
        );
        assert!(t_calls[0].args.contains(&"--".to_owned()));

        // Accessibility denial maps to actionable macOS Accessibility error.
        mock.push_err(
            1,
            "execution error: System Events got an error: osascript is not allowed assistive access. (-1719)",
        );
        let err = engine.keys().send_copy().expect_err("accessibility error");
        assert!(err.to_string().contains("Accessibility"));

        // AutoPasteConfig::for_platform("macos") defaults terminals to ClipboardCtrlV.
        assert_eq!(
            AutoPasteConfig::for_platform("macos").terminal_method,
            PasteMethod::ClipboardCtrlV
        );
        assert_eq!(
            AutoPasteConfig::for_platform("linux").terminal_method,
            PasteMethod::ClipboardCtrlShiftV
        );
    }

    #[test]
    #[ignore = "interactive"]
    fn windows_real_synthetic_keys_send_paste_interactive() {
        #[cfg(windows)]
        {
            let keys = WindowsSyntheticKeys;
            let _ = keys.modifiers_held();
            keys.send_paste().expect("send Ctrl+V");
        }
    }

    #[test]
    #[ignore = "interactive"]
    fn linux_real_synthetic_keys_probe_interactive() {
        let keys = LinuxSyntheticKeys::system();
        let _ = keys.active_backend();
    }
}
