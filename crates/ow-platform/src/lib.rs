//! Platform-specific OS integrations isolated behind clean, testable traits:
//! - [`command`]: injectable OS command runner (`CommandRunner`, `SystemCommandRunner`, `MockCommandRunner`) and Linux session detection
//! - [`credentials`]: OS credential store (`CredentialStore`, `MemoryCredentialStore`, Windows Credential Manager, Linux Secret Service + `.env` fallback, macOS Keychain)
//! - [`hotkeys`]: hotkey parser, canonicalizer, combo matcher, hold/toggle & double-tap state machines, mouse buttons, conflicts, and Windows/Linux/macOS global hook backends
//! - [`clipboard`]: clipboard port (`ClipboardPort`), ownership-verified snapshot & restore (`TemporaryClipboard`), fake, Windows, Linux (`wl-copy`/`wl-paste`, `xclip`/`xsel`), and macOS (`pbcopy`/`pbpaste`) clipboards
//! - [`focus`]: foreground window focus context, app catalog classification, browser site hints, fake, Windows, Linux (`hyprctl`, `xdotool`/`xprop`), and macOS (`osascript`/NSWorkspace) probes
//! - [`autopaste`]: synthetic keystroke driver (`SyntheticKeysPort`) and target-aware `AutoPasteEngine` across Windows, Linux (`wtype`/`ydotool`/`xdotool`), and macOS (`osascript` CGEvent)
//! - [`single_instance`]: cross-platform single-instance lock keyed by account + data-dir hash
//! - [`process`]: child environment sanitizer (`ProcessEnv`) and Job-Object-backed process launcher (`ProcessLauncher`)
//! - [`capture`]: screen capture, monitor/window enumeration, and display-affinity exclusion (`ScreenCapturePort`) across Windows, Linux (`grim`/`swaymsg`/`hyprctl`, `import`/`scrot`/`xrandr`), and macOS (`screencapture`)
//! - [`components`]: resumable SHA-256 component downloader, hard-link runtime/model adoption, and restart-staged swaps (`ComponentStore`, `ComponentAdopter`)
//! - [`updater`]: release feed client, code-identity & install probes, Zip64 manifest packaging, and transactional directory-swap updater with rollback & crash recovery
//! - [`windows_ext`]: cross-platform non-activating overlay window contract and Win32/X11 helpers (`set_window_non_activating`)

pub mod audio_activity;
pub mod autopaste;
pub mod capture;
pub mod clipboard;
pub mod command;
pub mod components;
pub mod context_capture;
pub mod credentials;
pub mod desktop_theme;
pub mod diagnostics;
pub mod edition;
pub mod error;
pub mod export;
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "gtk-clipboard")
))]
pub mod file_drag;
pub mod focus;
pub mod gpu;
pub mod hotkeys;
pub mod launch;
#[cfg(windows)]
pub mod loading_screen;
pub mod logs;
pub mod mac_access;
pub mod network;
pub mod process;
pub mod single_instance;
pub mod speaker;
pub mod speech_hub;
#[cfg(windows)]
pub mod startup_waveform;
pub mod updater;
pub mod walkthrough_paste;
pub mod windows_ext;

pub use error::{PlatformError, PlatformResult};
pub use windows_ext::set_window_non_activating;

/// Returns the Rust target OS identifier (`"windows"`, `"macos"`, `"linux"`, etc.).
#[must_use]
pub fn os_name() -> &'static str {
    std::env::consts::OS
}
