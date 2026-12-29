//! Hotkey grammar, canonicalization, combo matching, hold-vs-toggle & double-tap state machines,
//! mouse-button bindings, conflict detection, and global hotkey backend abstractions.

mod marks;
pub use marks::MarkBindings;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::command::{CommandRunner, LinuxSessionKind, SystemCommandRunner, detect_linux_session};
use crate::error::{PlatformError, PlatformResult};

/// Extra-info tag attached to every `SendInput` event emitted by OpenWhisper (`"FVKS"`).
/// Our low-level hooks pass tagged injected events through untouched so auto-paste chords
/// never trigger user hotkeys.
pub const SYNTHETIC_INPUT_TAG: usize = 0x4656_4B53;

/// Returns whether a low-level hook event is OpenWhisper's own synthetic input.
#[must_use]
pub const fn is_own_synthetic_input(injected: bool, extra_info: usize) -> bool {
    injected && extra_info == SYNTHETIC_INPUT_TAG
}

/// Minimum hold duration (ms) for push-and-hold recording to stop cleanly instead of
/// cancelling or entering hands-free double-tap latch.
pub const RECORD_MIN_HOLD_MS: u64 = 250;

/// Window (ms) after releasing a short tap during which a second press latches hands-free recording.
pub const RECORD_LATCH_WINDOW_MS: u64 = 400;

/// Default debounce interval (ms) for toggle hotkeys.
pub const DEFAULT_DEBOUNCE_MS: u64 = 300;
const REPEAT_WINDOW_SECS: f64 = 2.5;

/// Hotkey spelling vocabulary (matches OpenWhisper's Windows vs pynput grammars).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vocabulary {
    Windows,
    Pynput,
}

impl Vocabulary {
    /// Returns the default vocabulary for the current OS.
    #[must_use]
    pub const fn platform_default() -> Self {
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(not(windows))]
        {
            Self::Pynput
        }
    }
}

/// Supported mouse buttons for shortcut bindings (`mouse3`/middle, `mouse4`, `mouse5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Mouse3,
    Mouse4,
    Mouse5,
}

impl MouseButton {
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Mouse3 => "mouse3",
            Self::Mouse4 => "mouse4",
            Self::Mouse5 => "mouse5",
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Mouse3 => "Mouse 3",
            Self::Mouse4 => "Mouse 4",
            Self::Mouse5 => "Mouse 5",
        }
    }

    #[must_use]
    pub fn from_key_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "mouse3" | "middle" | "mbutton" => Some(Self::Mouse3),
            "mouse4" | "xbutton1" => Some(Self::Mouse4),
            "mouse5" | "xbutton2" => Some(Self::Mouse5),
            _ => None,
        }
    }
}

/// Returns whether a parsed main key names a supported mouse button.
#[must_use]
pub fn is_mouse_key(main_key: Option<&str>) -> bool {
    main_key.and_then(MouseButton::from_key_name).is_some()
}

/// Returns an explanatory UI note when a hotkey binds a mouse button.
#[must_use]
pub fn mouse_shortcut_note(hotkey: &str, vocabulary: Vocabulary) -> String {
    let parsed = parse_hotkey(hotkey, vocabulary);
    let Some(button) = parsed
        .main_key
        .as_deref()
        .and_then(MouseButton::from_key_name)
    else {
        return String::new();
    };
    let (name, action) = match button {
        MouseButton::Mouse3 => ("Mouse 3", "Middle Click"),
        MouseButton::Mouse4 => ("Mouse 4", "Back"),
        MouseButton::Mouse5 => ("Mouse 5", "Forward"),
    };
    if vocabulary == Vocabulary::Windows {
        format!("{name} won't work as {action} in other apps while it's a shortcut.")
    } else if parsed.modifiers.is_empty() {
        format!("{name} also still goes {action} in the app you're using.")
    } else {
        String::new()
    }
}

/// Parsed representation of a hotkey string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct ParsedHotkey {
    pub modifiers: BTreeSet<String>,
    pub main_key: Option<String>,
}

impl ParsedHotkey {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.main_key.is_none()
    }

    #[must_use]
    pub fn is_mouse(&self) -> bool {
        is_mouse_key(self.main_key.as_deref())
    }
}

const WINDOWS_MODIFIER_ALIASES: &[(&str, &str)] = &[
    ("ctrl", "ctrl"),
    ("control", "ctrl"),
    ("alt", "alt"),
    ("shift", "shift"),
    ("win", "win"),
    ("windows", "win"),
    ("super", "win"),
    ("cmd", "win"),
    ("meta", "win"),
];
const WINDOWS_MODIFIER_ORDER: &[&str] = &["ctrl", "alt", "shift", "win"];

const PYNPUT_MODIFIER_ALIASES: &[(&str, &str)] = &[
    ("cmd", "cmd"),
    ("command", "cmd"),
    ("win", "cmd"),
    ("super", "cmd"),
    ("meta", "cmd"),
    ("ctrl", "ctrl"),
    ("control", "ctrl"),
    ("alt", "alt"),
    ("option", "alt"),
    ("opt", "alt"),
    ("shift", "shift"),
];
const PYNPUT_MAIN_KEY_ALIASES: &[(&str, &str)] = &[
    ("escape", "esc"),
    ("return", "enter"),
    ("del", "delete"),
    ("ins", "insert"),
    ("pgup", "page_up"),
    ("pgdn", "page_down"),
    // WebView key names from the shortcut editor.
    ("pageup", "page_up"),
    ("pagedown", "page_down"),
    ("arrowleft", "left"),
    ("arrowright", "right"),
    ("arrowup", "up"),
    ("arrowdown", "down"),
];
const PYNPUT_MODIFIER_ORDER: &[&str] = &["cmd", "ctrl", "alt", "shift"];

fn find_alias<'a>(table: &'a [(&str, &str)], token: &str) -> Option<&'a str> {
    table
        .iter()
        .find_map(|(from, to)| (*from == token).then_some(*to))
}

// Num Lock off on Windows: scan code, navigation VK, Python's saved keypad
// name, and the physical key captured by the shortcut editor. The dedicated
// navigation cluster shares these VKs and scan codes but sets LLKHF_EXTENDED.
const WINDOWS_KEYPAD_NAVIGATION: &[(u32, u32, &str, &str)] = &[
    (0x52, 0x2D, "kp insert", "kp 0"),
    (0x4F, 0x23, "kp end", "kp 1"),
    (0x50, 0x28, "kp down", "kp 2"),
    (0x51, 0x22, "kp page down", "kp 3"),
    (0x4B, 0x25, "kp left", "kp 4"),
    (0x4C, 0x0C, "kp clear", "kp 5"),
    (0x4D, 0x27, "kp right", "kp 6"),
    (0x47, 0x24, "kp home", "kp 7"),
    (0x48, 0x26, "kp up", "kp 8"),
    (0x49, 0x21, "kp page up", "kp 9"),
    (0x53, 0x2E, "kp delete", "kp ."),
];

/// Parses a hotkey string (e.g. `"Ctrl+Shift+F12"`, `"kp *"`, `"ctrl+mouse4"`) into
/// canonical modifiers and main key under the requested vocabulary.
#[must_use]
pub fn parse_hotkey(hotkey: &str, vocabulary: Vocabulary) -> ParsedHotkey {
    let mut parsed = ParsedHotkey::default();
    if hotkey.trim().is_empty() {
        return parsed;
    }

    let lower = hotkey.trim().to_ascii_lowercase();
    let keypad_plus = ["kp +", "kp_+", "num +"]
        .iter()
        .any(|suffix| lower.ends_with(suffix));
    let parts: Vec<String> = lower
        .split('+')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return parsed;
    }

    let (modifier_aliases, main_aliases) = match vocabulary {
        Vocabulary::Windows => (WINDOWS_MODIFIER_ALIASES, None),
        Vocabulary::Pynput => (PYNPUT_MODIFIER_ALIASES, Some(PYNPUT_MAIN_KEY_ALIASES)),
    };

    let mut main = parts[parts.len() - 1].clone();
    // The editor uses WebView key names. The hook uses OpenWhisper key names.
    if keypad_plus {
        main = "kp +".into();
    } else if let Some(key) = main
        .strip_prefix("num ")
        .or_else(|| main.strip_prefix("kp_"))
    {
        main = format!("kp {key}");
    } else if vocabulary == Vocabulary::Windows {
        main = match main.as_str() {
            "arrowleft" => "left",
            "arrowright" => "right",
            "arrowup" => "up",
            "arrowdown" => "down",
            "pageup" | "page_up" => "page up",
            "pagedown" | "page_down" => "page down",
            "esc" => "escape",
            "mouse 4" => "mouse4",
            "mouse 5" => "mouse5",
            _ => &main,
        }
        .to_owned();
    }
    if vocabulary == Vocabulary::Windows
        && let Some(&(_, _, _, physical)) = WINDOWS_KEYPAD_NAVIGATION
            .iter()
            .find(|&&(_, _, alias, _)| alias == main.as_str())
    {
        main = physical.to_owned();
    }
    if let Some(table) = main_aliases
        && let Some(alias) = find_alias(table, &main)
    {
        main = alias.to_owned();
    }
    parsed.main_key = Some(main);

    for token in &parts[..parts.len() - 1] {
        if let Some(canonical) = find_alias(modifier_aliases, token) {
            parsed.modifiers.insert(canonical.to_owned());
        }
    }
    parsed
}

/// Formats modifiers and main key into canonical storage form.
#[must_use]
pub fn format_hotkey(
    modifiers: &BTreeSet<String>,
    main_key: Option<&str>,
    vocabulary: Vocabulary,
) -> String {
    let order = match vocabulary {
        Vocabulary::Windows => WINDOWS_MODIFIER_ORDER,
        Vocabulary::Pynput => PYNPUT_MODIFIER_ORDER,
    };
    let mut parts = Vec::with_capacity(order.len() + 1);
    for &modifier in order {
        if modifiers.contains(modifier) {
            parts.push(modifier);
        }
    }
    if let Some(main) = main_key
        && !main.is_empty()
    {
        parts.push(main);
    }
    parts.join("+")
}

/// Canonicalizes a hotkey string, converting `kp_` prefixes to `kp ` and sorting modifiers.
#[must_use]
pub fn normalize_hotkey(hotkey: &str, vocabulary: Vocabulary) -> String {
    let spaced = hotkey.replace("kp_", "kp ");
    let parsed = parse_hotkey(&spaced, vocabulary);
    format_hotkey(&parsed.modifiers, parsed.main_key.as_deref(), vocabulary)
}

fn title_case_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut new_word = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if new_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                new_word = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

/// Formats a hotkey string for human-readable UI display.
#[must_use]
pub fn format_hotkey_display(hotkey: &str, vocabulary: Vocabulary, mac_symbols: bool) -> String {
    if hotkey.is_empty() {
        return String::new();
    }
    let parsed = parse_hotkey(hotkey, vocabulary);
    let Some(main_key) = parsed.main_key.as_deref() else {
        return hotkey.to_owned();
    };

    let mut parts = Vec::new();
    match vocabulary {
        Vocabulary::Windows => {
            const DISPLAY: &[(&str, &str)] = &[
                ("ctrl", "Ctrl"),
                ("alt", "Alt"),
                ("shift", "Shift"),
                ("win", "Win"),
            ];
            for &(modifier, label) in DISPLAY {
                if parsed.modifiers.contains(modifier) {
                    parts.push(label.to_owned());
                }
            }
            let main_display = if let Some(rest) = main_key.strip_prefix("kp ") {
                rest.to_owned()
            } else if let Some(mouse) = MouseButton::from_key_name(main_key) {
                mouse.display_name().to_owned()
            } else if main_key.chars().count() == 1 {
                main_key.to_uppercase()
            } else {
                title_case_ascii(main_key)
            };
            parts.push(main_display);
            parts.join("+")
        }
        Vocabulary::Pynput => {
            const MAC: &[(&str, &str)] =
                &[("cmd", "⌘"), ("ctrl", "⌃"), ("alt", "⌥"), ("shift", "⇧")];
            const LINUX: &[(&str, &str)] = &[
                ("cmd", "Super"),
                ("ctrl", "Ctrl"),
                ("alt", "Alt"),
                ("shift", "Shift"),
            ];
            for &(modifier, label) in if mac_symbols { MAC } else { LINUX } {
                if parsed.modifiers.contains(modifier) {
                    parts.push(label.to_owned());
                }
            }
            let main_display = if let Some(mouse) = MouseButton::from_key_name(main_key) {
                mouse.display_name().to_owned()
            } else if main_key.chars().count() == 1 {
                main_key.to_uppercase()
            } else if mac_symbols {
                match main_key {
                    "escape" | "esc" => "⎋".to_owned(),
                    "enter" => "↩".to_owned(),
                    "space" => "Space".to_owned(),
                    "tab" => "⇥".to_owned(),
                    "delete" | "backspace" => "⌫".to_owned(),
                    _ => title_case_ascii(main_key),
                }
            } else {
                let spaced = main_key.replace('_', " ");
                let titled = title_case_ascii(&spaced);
                if let Some(rest) = titled.strip_prefix("Kp ") {
                    format!("Num {rest}")
                } else {
                    titled
                }
            };
            parts.push(main_display);
            if mac_symbols {
                parts.join("")
            } else {
                parts.join("+")
            }
        }
    }
}

/// Default OpenWhisper hotkey bindings for the specified platform (`"windows"`, `"linux"`, `"darwin"`).
#[must_use]
pub fn default_hotkeys(platform: &str) -> Vec<(&'static str, &'static str)> {
    let mac = platform.eq_ignore_ascii_case("darwin") || platform.eq_ignore_ascii_case("macos");
    vec![
        ("record_toggle", if mac { "ctrl+alt+r" } else { "kp *" }),
        ("cancel", if mac { "ctrl+alt+escape" } else { "kp -" }),
        (
            "enable_disable",
            if mac {
                "ctrl+alt+shift+r"
            } else {
                "ctrl+alt+kp *"
            },
        ),
        ("minimize_tray", "ctrl+alt+m"),
        ("meeting_toggle", ""),
        ("command_mode", ""),
        ("scratchpad_toggle", ""),
        ("cycle_language", ""),
        ("paste_last_original", ""),
        ("route_record", ""),
        ("walkthrough", ""),
        ("screenshot", ""),
        ("paste_walkthrough", "ctrl+shift+f12"),
    ]
}

/// Human-readable labels for standard OpenWhisper actions.
#[must_use]
pub fn standard_action_label(action: &str) -> String {
    match action {
        "record_toggle" => "Recording".to_owned(),
        "cancel" => "Cancel".to_owned(),
        "meeting_toggle" => "Meeting Mode".to_owned(),
        "enable_disable" => "Enable/disable".to_owned(),
        "minimize_tray" => "Minimize to tray".to_owned(),
        "command_mode" => "Command Mode".to_owned(),
        "scratchpad_toggle" => "Scratchpad".to_owned(),
        "cycle_language" => "Switch language".to_owned(),
        "paste_last_original" => "Paste original".to_owned(),
        "route_record" => "Route by voice".to_owned(),
        "walkthrough" => "Walkthrough".to_owned(),
        "screenshot" => "Screenshot".to_owned(),
        "paste_walkthrough" => "Paste latest walkthrough".to_owned(),
        other => other.replace('_', " "),
    }
}

/// Category of a hotkey binding participating in conflict detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    Standard,
    Profile,
    Transform,
    Action,
}

/// A named shortcut binding used for conflict checking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictBinding {
    pub kind: ConflictKind,
    pub id: String,
    pub label: String,
    pub hotkey: String,
}

/// Describes a detected shortcut collision between a candidate hotkey and an existing binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyConflict {
    pub kind: ConflictKind,
    pub id: String,
    pub label: String,
    pub canonical_hotkey: String,
}

/// Checks whether `candidate` collides with any binding in `existing` under `vocabulary`.
/// Optionally excludes `(exclude_kind, exclude_id)` so editing a binding does not conflict with itself.
#[must_use]
pub fn detect_conflict(
    candidate: &str,
    existing: &[ConflictBinding],
    exclude: Option<(ConflictKind, &str)>,
    vocabulary: Vocabulary,
) -> Option<HotkeyConflict> {
    if candidate.trim().is_empty() {
        return None;
    }
    let normalized_candidate = normalize_hotkey(candidate, vocabulary);
    let wanted = parse_hotkey(&normalized_candidate, vocabulary);
    if wanted.is_empty() {
        return None;
    }

    for binding in existing {
        if let Some((ex_kind, ex_id)) = exclude
            && binding.kind == ex_kind
            && binding.id == ex_id
        {
            continue;
        }
        if binding.hotkey.trim().is_empty() {
            continue;
        }
        let other_norm = normalize_hotkey(&binding.hotkey, vocabulary);
        let other = parse_hotkey(&other_norm, vocabulary);
        if other == wanted {
            return Some(HotkeyConflict {
                kind: binding.kind,
                id: binding.id.clone(),
                label: binding.label.clone(),
                canonical_hotkey: normalized_candidate,
            });
        }
    }
    None
}

/// Finds all pairwise hotkey conflicts across a set of bindings.
#[must_use]
pub fn find_all_conflicts(
    bindings: &[ConflictBinding],
    vocabulary: Vocabulary,
) -> Vec<(ConflictBinding, HotkeyConflict)> {
    let mut results = Vec::new();
    for (idx, binding) in bindings.iter().enumerate() {
        if binding.hotkey.trim().is_empty() {
            continue;
        }
        if let Some(conflict) = detect_conflict(
            &binding.hotkey,
            &bindings[idx + 1..],
            Some((binding.kind, &binding.id)),
            vocabulary,
        ) {
            results.push((binding.clone(), conflict));
        }
    }
    results
}

/// Trigger behavior for a hotkey binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    #[default]
    Toggle,
    Hold,
    DoubleTap,
}

/// Simple monotonic debouncer matching `services/_hotkey_common.py`.
#[derive(Debug, Clone)]
pub struct Debouncer {
    interval_secs: f64,
    last_trigger: Option<f64>,
}

impl Debouncer {
    #[must_use]
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_secs: interval_ms as f64 / 1000.0,
            last_trigger: None,
        }
    }

    /// Returns `true` if enough time has elapsed since the previous trigger.
    pub fn should_trigger_at(&mut self, now_secs: f64) -> bool {
        match self.last_trigger {
            None => {
                self.last_trigger = Some(now_secs);
                true
            }
            Some(prev) if now_secs - prev > self.interval_secs => {
                self.last_trigger = Some(now_secs);
                true
            }
            Some(_) => false,
        }
    }

    pub fn reset(&mut self) {
        self.last_trigger = None;
    }
}

/// Push-and-hold recording state machine with optional hands-free double-tap latch
/// (matches `src/hotkeys/hold_machine.cpp` and `services/runtime/hotkeys.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldState {
    Idle,
    Holding,
    TapPending,
    Latched,
}

/// Side-effect outputs emitted by [`HoldMachine`].
#[derive(Debug, Clone, PartialEq)]
pub enum HoldOutput {
    Start,
    Stop,
    Cancel,
    Latch,
    Unlatch,
    ArmDeadline { at: f64, generation: u64 },
    CancelDeadline,
}

/// Host state queried by [`HoldMachine`].
pub trait HoldHost {
    fn is_recording(&self) -> bool;
    fn capture_canceled(&self) -> bool;
    fn hands_free_latch(&self) -> bool;
    fn wait_until_recording(&mut self, timeout_secs: f64) -> bool;
    /// Carries out an emitted output. For [`HoldOutput::Start`], returns whether the start was accepted.
    fn perform(&mut self, output: &HoldOutput) -> bool;
}

/// Stateful push-and-hold + hands-free double-tap latch controller.
#[derive(Debug, Clone)]
pub struct HoldMachine {
    state: HoldState,
    press_time: Option<f64>,
    start_accepted: bool,
    generation: u64,
    latch_deadline: f64,
    recordings_ended: u64,
    hold_epoch: u64,
    min_hold_ms: f64,
    latch_window_ms: f64,
}

impl Default for HoldMachine {
    fn default() -> Self {
        Self::new(RECORD_MIN_HOLD_MS, RECORD_LATCH_WINDOW_MS)
    }
}

impl HoldMachine {
    #[must_use]
    pub fn new(min_hold_ms: u64, latch_window_ms: u64) -> Self {
        Self {
            state: HoldState::Idle,
            press_time: None,
            start_accepted: false,
            generation: 0,
            latch_deadline: 0.0,
            recordings_ended: 0,
            hold_epoch: 0,
            min_hold_ms: min_hold_ms as f64,
            latch_window_ms: latch_window_ms as f64,
        }
    }

    #[must_use]
    pub fn state(&self) -> HoldState {
        self.state
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn emit(
        &self,
        host: &mut dyn HoldHost,
        done: &mut Vec<HoldOutput>,
        output: HoldOutput,
    ) -> bool {
        let ok = host.perform(&output);
        done.push(output);
        ok
    }

    /// Processes a press of the hold-mode record hotkey at monotonic timestamp `at` (seconds).
    pub fn press(&mut self, host: &mut dyn HoldHost, at: f64) -> Vec<HoldOutput> {
        let mut done = Vec::new();
        self.expire_tap(host, &mut done, at);
        self.drop_stale(host, &mut done);

        if self.state == HoldState::TapPending {
            self.latch(host, &mut done);
            return done;
        }
        if self.state == HoldState::Latched {
            self.reset_hold(host, &mut done);
            self.emit(host, &mut done, HoldOutput::Stop);
            return done;
        }
        if self.state == HoldState::Holding
            && self.start_accepted
            && self.recordings_ended == self.hold_epoch
            && host.is_recording()
        {
            // Release was lost (e.g. hook refresh); continue holding until next release.
            return done;
        }

        self.reset_hold(host, &mut done);
        if host.is_recording() {
            return done;
        }
        self.press_time = Some(at);
        self.hold_epoch = self.recordings_ended;
        self.start_accepted = self.emit(host, &mut done, HoldOutput::Start);
        if self.start_accepted {
            self.state = HoldState::Holding;
        }
        done
    }

    /// Processes a release of the hold-mode record hotkey at monotonic timestamp `at` (seconds).
    pub fn release(&mut self, host: &mut dyn HoldHost, at: f64) -> Vec<HoldOutput> {
        let mut done = Vec::new();
        self.expire_tap(host, &mut done, at);
        if matches!(self.state, HoldState::TapPending | HoldState::Latched) {
            return done;
        }
        let pressed = self.press_time.take();
        self.state = HoldState::Idle;
        if !self.start_accepted {
            return done;
        }
        self.start_accepted = false;
        if !host.wait_until_recording(0.5) {
            return done;
        }
        if host.capture_canceled() {
            return done;
        }
        let held_ms = match pressed {
            Some(t) => (at - t) * 1000.0,
            _ => 0.0,
        };
        if held_ms >= self.min_hold_ms {
            self.emit(host, &mut done, HoldOutput::Stop);
        } else if !host.hands_free_latch() {
            self.emit(host, &mut done, HoldOutput::Cancel);
        } else if self.recordings_ended == self.hold_epoch {
            self.await_second_tap(host, &mut done, at);
        }
        done
    }

    /// Processes a timer firing for a previously armed tap deadline.
    pub fn deadline(&mut self, host: &mut dyn HoldHost, generation: u64) -> Vec<HoldOutput> {
        let mut done = Vec::new();
        if generation == self.generation && self.state == HoldState::TapPending {
            self.cancel_tap(host, &mut done);
        }
        done
    }

    /// Signals that any active recording ended (stop, cancel, tray, or error).
    /// Returns `true` if a pending/latched hold may now be stale.
    pub fn recording_ended(&mut self) -> bool {
        self.recordings_ended += 1;
        matches!(self.state, HoldState::TapPending | HoldState::Latched)
    }

    pub fn drop_stale_latch(&mut self, host: &mut dyn HoldHost) -> Vec<HoldOutput> {
        let mut done = Vec::new();
        self.drop_stale(host, &mut done);
        done
    }

    pub fn reset(&mut self, host: &mut dyn HoldHost) -> Vec<HoldOutput> {
        let mut done = Vec::new();
        self.reset_hold(host, &mut done);
        done
    }

    fn await_second_tap(
        &mut self,
        host: &mut dyn HoldHost,
        done: &mut Vec<HoldOutput>,
        released_at: f64,
    ) {
        self.state = HoldState::TapPending;
        self.generation += 1;
        self.latch_deadline = released_at + self.latch_window_ms / 1000.0;
        self.emit(
            host,
            done,
            HoldOutput::ArmDeadline {
                at: self.latch_deadline,
                generation: self.generation,
            },
        );
    }

    fn expire_tap(&mut self, host: &mut dyn HoldHost, done: &mut Vec<HoldOutput>, at: f64) {
        if self.state == HoldState::TapPending && at > self.latch_deadline {
            self.cancel_tap(host, done);
        }
    }

    fn cancel_tap(&mut self, host: &mut dyn HoldHost, done: &mut Vec<HoldOutput>) {
        self.reset_hold(host, done);
        if self.recordings_ended != self.hold_epoch {
            return;
        }
        if host.is_recording() && !host.capture_canceled() {
            self.emit(host, done, HoldOutput::Cancel);
        }
    }

    fn latch(&mut self, host: &mut dyn HoldHost, done: &mut Vec<HoldOutput>) {
        self.state = HoldState::Latched;
        self.generation += 1;
        self.emit(host, done, HoldOutput::CancelDeadline);
        self.emit(host, done, HoldOutput::Latch);
    }

    fn drop_stale(&mut self, host: &mut dyn HoldHost, done: &mut Vec<HoldOutput>) {
        if matches!(self.state, HoldState::TapPending | HoldState::Latched)
            && self.recordings_ended != self.hold_epoch
        {
            self.reset_hold(host, done);
        }
    }

    fn reset_hold(&mut self, host: &mut dyn HoldHost, done: &mut Vec<HoldOutput>) {
        let was_latched = self.state == HoldState::Latched;
        self.state = HoldState::Idle;
        self.generation += 1;
        self.press_time = None;
        self.start_accepted = false;
        if was_latched {
            self.emit(host, done, HoldOutput::Unlatch);
        }
    }
}

/// Standalone double-tap detector for shortcuts triggered by two quick taps of the same key/combo.
#[derive(Debug, Clone)]
pub struct DoubleTapDetector {
    max_tap_hold_secs: f64,
    max_gap_secs: f64,
    press_started_at: Option<f64>,
    first_tap_released_at: Option<f64>,
    interrupted: bool,
}

impl Default for DoubleTapDetector {
    fn default() -> Self {
        Self::new(RECORD_MIN_HOLD_MS, RECORD_LATCH_WINDOW_MS)
    }
}

impl DoubleTapDetector {
    #[must_use]
    pub fn new(max_tap_hold_ms: u64, max_gap_ms: u64) -> Self {
        Self {
            max_tap_hold_secs: max_tap_hold_ms as f64 / 1000.0,
            max_gap_secs: max_gap_ms as f64 / 1000.0,
            press_started_at: None,
            first_tap_released_at: None,
            interrupted: false,
        }
    }

    /// Records a press of the target key at `at` (seconds).
    /// Returns `true` if this press completes a valid double-tap.
    pub fn on_target_press(&mut self, at: f64) -> bool {
        if self.press_started_at.is_some() {
            // Auto-repeat while still held.
            return false;
        }
        if let Some(prev_release) = self.first_tap_released_at {
            self.first_tap_released_at = None;
            if !self.interrupted && at >= prev_release && (at - prev_release) <= self.max_gap_secs {
                self.press_started_at = Some(at);
                self.interrupted = true; // consume so a third tap starts fresh
                return true;
            }
        }
        self.press_started_at = Some(at);
        self.interrupted = false;
        false
    }

    /// Records a release of the target key at `at` (seconds).
    pub fn on_target_release(&mut self, at: f64) {
        let Some(pressed_at) = self.press_started_at.take() else {
            return;
        };
        if self.interrupted {
            self.interrupted = false;
            self.first_tap_released_at = None;
            return;
        }
        let held = at - pressed_at;
        if held >= 0.0 && held <= self.max_tap_hold_secs {
            self.first_tap_released_at = Some(at);
        } else {
            self.first_tap_released_at = None;
        }
    }

    /// Notifies the detector that an unrelated key was pressed, breaking any pending tap sequence.
    pub fn on_other_key(&mut self) {
        self.interrupted = true;
        self.first_tap_released_at = None;
    }

    pub fn reset(&mut self) {
        self.press_started_at = None;
        self.first_tap_released_at = None;
        self.interrupted = false;
    }
}

/// Raw keyboard or mouse button input event fed into [`HotkeyMatcher`].
#[derive(Debug, Clone, PartialEq)]
pub enum RawInputEvent {
    Key {
        /// Canonical lowercase key name (e.g. `"ctrl"`, `"a"`, `"kp *"`, `"f12"`, `"escape"`).
        key: String,
        pressed: bool,
        injected: bool,
        extra_info: usize,
        timestamp_secs: f64,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
        injected: bool,
        extra_info: usize,
        timestamp_secs: f64,
    },
}

/// A registered hotkey binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyRegistration {
    pub id: String,
    pub action: String,
    pub hotkey: String,
    pub trigger_mode: TriggerMode,
    pub suppress: bool,
}

/// Event emitted when a registered hotkey triggers or releases.
#[derive(Debug, Clone, PartialEq)]
pub struct HotkeyEvent {
    pub binding_id: String,
    pub action: String,
    pub kind: HotkeyEventKind,
    pub timestamp_secs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyEventKind {
    Triggered,
    Pressed,
    Released,
    DoubleTapped,
}

/// Result of feeding one [`RawInputEvent`] into [`HotkeyMatcher`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MatchDecision {
    pub events: Vec<HotkeyEvent>,
    pub swallow: bool,
}

#[derive(Debug, Clone)]
struct CompiledBinding {
    registration: HotkeyRegistration,
    parsed: ParsedHotkey,
    debouncer: Debouncer,
    double_tap: DoubleTapDetector,
}

/// Stateful combo matcher handling keyboard combos, mouse-button bindings, hold vs toggle vs
/// double-tap modes, suppression, debouncing, and synthetic-input filtering.
#[derive(Debug)]
pub struct HotkeyMatcher {
    vocabulary: Vocabulary,
    enabled: bool,
    debounce_ms: u64,
    bindings: Vec<CompiledBinding>,
    pressed_modifiers: BTreeSet<String>,
    pressed_keys: HashSet<String>,
    last_down: Option<(String, f64)>,
    active_holds: HashMap<String, HotkeyEvent>,
    suppressed: HashSet<String>,
    capture_until: Option<std::time::Instant>,
}

impl HotkeyMatcher {
    #[must_use]
    pub fn new(vocabulary: Vocabulary) -> Self {
        Self {
            vocabulary,
            enabled: true,
            debounce_ms: DEFAULT_DEBOUNCE_MS,
            bindings: Vec::new(),
            pressed_modifiers: BTreeSet::new(),
            pressed_keys: HashSet::new(),
            last_down: None,
            active_holds: HashMap::new(),
            suppressed: HashSet::new(),
            capture_until: None,
        }
    }

    pub fn set_debounce_ms(&mut self, debounce_ms: u64) {
        self.debounce_ms = debounce_ms;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        // A key already down must still deliver its release.
        for binding in &mut self.bindings {
            binding.debouncer.reset();
        }
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Registers or replaces a binding by `id`.
    pub fn register(&mut self, registration: HotkeyRegistration) -> PlatformResult<()> {
        let normalized = normalize_hotkey(&registration.hotkey, self.vocabulary);
        let parsed = parse_hotkey(&normalized, self.vocabulary);
        if parsed.is_empty() {
            return Err(PlatformError::InvalidInput(format!(
                "hotkey '{}' for '{}' has no main key",
                registration.hotkey, registration.id
            )));
        }
        self.bindings
            .retain(|b| b.registration.id != registration.id);
        self.bindings.push(CompiledBinding {
            registration,
            parsed,
            debouncer: Debouncer::new(self.debounce_ms),
            double_tap: DoubleTapDetector::default(),
        });
        Ok(())
    }

    pub fn unregister(&mut self, id: &str) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.registration.id != id);
        self.bindings.len() != before
    }

    pub fn clear(&mut self) {
        self.bindings.clear();
    }

    #[must_use]
    pub fn has_mouse_bindings(&self) -> bool {
        self.bindings.iter().any(|b| b.parsed.is_mouse())
    }

    #[must_use]
    pub fn active_modifiers(&self) -> &BTreeSet<String> {
        &self.pressed_modifiers
    }

    fn canonical_modifier(&self, key: &str) -> Option<&'static str> {
        let aliases = match self.vocabulary {
            Vocabulary::Windows => WINDOWS_MODIFIER_ALIASES,
            Vocabulary::Pynput => PYNPUT_MODIFIER_ALIASES,
        };
        let lower = key.trim().to_ascii_lowercase();
        let stripped = lower
            .strip_prefix("left ")
            .or_else(|| lower.strip_prefix("right "))
            .unwrap_or(&lower);
        find_alias(aliases, stripped)
    }

    fn canonical_main_key(&self, key: &str) -> String {
        let lower = key.trim().to_ascii_lowercase().replace("kp_", "kp ");
        if self.vocabulary == Vocabulary::Pynput
            && let Some(alias) = find_alias(PYNPUT_MAIN_KEY_ALIASES, &lower)
        {
            return alias.to_owned();
        }
        lower
    }

    /// Reserve the configured keypad shortcut through WM_HOTKEY as a second delivery path.
    /// Hold bindings need releases, so those always use the low-level hook.
    #[cfg(any(windows, test))]
    fn keypad_reservation(&self, action: &str) -> Option<(u32, u32)> {
        if !self.enabled
            || self
                .capture_until
                .is_some_and(|until| std::time::Instant::now() < until)
        {
            return None;
        }
        let binding = self.bindings.iter().find(|b| {
            b.registration.action == action && b.registration.trigger_mode == TriggerMode::Toggle
        })?;
        let main = binding.parsed.main_key.as_deref()?;
        // Only reserve unambiguous VKs. WM_HOTKEY has no scan code or extended
        // bit, so registering VK_UP for Num 8 would also steal ordinary Up.
        // The keyboard hook handles the Num Lock off variants.
        let vk = (0x60..=0x6F).find(|v| win32_vk_to_key_name(*v).as_deref() == Some(main))?;
        let mut flags = 0;
        for (name, mask) in [("alt", 1), ("ctrl", 2), ("shift", 4), ("win", 8)] {
            if binding.parsed.modifiers.contains(name) {
                flags |= mask;
            }
        }
        Some((flags, vk))
    }

    #[cfg(any(windows, test))]
    fn reserved_keypad(
        &mut self,
        action: &str,
        combo: (u32, u32),
        now: f64,
    ) -> Option<HotkeyEvent> {
        if self.keypad_reservation(action) != Some(combo) {
            return None;
        }
        let key = win32_vk_to_key_name(combo.1)?;
        // If the hook already claimed this press, it owns the release too.
        if self.suppressed.contains(&key)
            && self
                .last_down
                .as_ref()
                .is_some_and(|(k, t)| k == &key && now - t <= REPEAT_WINDOW_SECS)
        {
            return None;
        }
        let binding = self.bindings.iter_mut().find(|b| {
            b.registration.action == action && b.registration.trigger_mode == TriggerMode::Toggle
        })?;
        binding
            .debouncer
            .should_trigger_at(now)
            .then(|| HotkeyEvent {
                binding_id: binding.registration.id.clone(),
                action: binding.registration.action.clone(),
                kind: HotkeyEventKind::Triggered,
                timestamp_secs: now,
            })
    }

    /// Use the actual modifier state before matching a Windows shortcut. A missing
    /// Ctrl/Alt release after UAC, locking Windows or a task switch must not stick.
    #[cfg(any(windows, test))]
    fn sync_windows_modifiers(&mut self, down: impl Fn(i32) -> bool) {
        for (name, vk) in [
            ("ctrl", 0x11),
            ("alt", 0x12),
            ("shift", 0x10),
            ("win", 0x5B),
        ] {
            if down(vk) || (name == "win" && down(0x5C)) {
                if !self.pressed_modifiers.contains(name) {
                    self.pressed_modifiers.insert(name.to_owned());
                }
            } else {
                self.pressed_modifiers.remove(name);
            }
        }
    }

    #[cfg(any(windows, test))]
    fn keyboard_hold_active(&self, now: f64) -> bool {
        self.last_down.as_ref().is_some_and(|(k, t)| {
            now - t <= REPEAT_WINDOW_SECS && self.active_holds.contains_key(k)
        })
    }

    /// Processes a single raw key or mouse button event and returns triggered events + swallow flag.
    pub fn process(&mut self, event: RawInputEvent) -> MatchDecision {
        let keyboard = matches!(event, RawInputEvent::Key { .. });
        let (key_name, pressed, injected, extra_info, ts) = match event {
            RawInputEvent::Key {
                key,
                pressed,
                injected,
                extra_info,
                timestamp_secs,
            } => (
                self.canonical_main_key(&key),
                pressed,
                injected,
                extra_info,
                timestamp_secs,
            ),
            RawInputEvent::MouseButton {
                button,
                pressed,
                injected,
                extra_info,
                timestamp_secs,
            } => (
                button.canonical_name().to_owned(),
                pressed,
                injected,
                extra_info,
                timestamp_secs,
            ),
        };

        if is_own_synthetic_input(injected, extra_info) {
            return MatchDecision::default();
        }

        // Update modifier state if this key is a modifier.
        let modifier_canon = self.canonical_modifier(&key_name);
        if let Some(mod_name) = modifier_canon {
            if pressed {
                self.pressed_modifiers.insert(mod_name.to_owned());
            } else {
                self.pressed_modifiers.remove(mod_name);
            }
        }

        let mut decision = MatchDecision::default();

        if pressed {
            if keyboard && self.vocabulary == Vocabulary::Windows {
                // Match Python's physical repeat window. A swallowed key-up used to
                // leave the key permanently disabled until OpenWhisper was restarted.
                let repeat = self
                    .last_down
                    .as_ref()
                    .is_some_and(|(key, at)| *key == key_name && ts - at <= REPEAT_WINDOW_SECS);
                self.last_down = Some((key_name.clone(), ts));
                if !repeat && !self.active_holds.contains_key(&key_name) {
                    self.pressed_keys.remove(&key_name);
                    self.suppressed.remove(&key_name);
                }
            }
            if !self.pressed_keys.insert(key_name.clone()) {
                decision.swallow = self.suppressed.contains(&key_name);
                return decision;
            }
            if self
                .capture_until
                .is_some_and(|end| std::time::Instant::now() < end)
            {
                return decision;
            }

            // Notify double-tap detectors of unrelated keys.
            for binding in &mut self.bindings {
                if binding.registration.trigger_mode == TriggerMode::DoubleTap
                    && binding.parsed.main_key.as_deref() != Some(key_name.as_str())
                {
                    binding.double_tap.on_other_key();
                }
            }

            // Compute effective modifiers excluding the key itself if it's a modifier-only binding.
            let mut effective_mods = self.pressed_modifiers.clone();
            if let Some(mod_name) = modifier_canon {
                effective_mods.remove(mod_name);
            }

            for binding in &mut self.bindings {
                if !self.enabled && binding.registration.action != "enable_disable" {
                    continue;
                }
                if binding.parsed.main_key.as_deref() != Some(key_name.as_str()) {
                    continue;
                }
                if binding.parsed.modifiers != effective_mods {
                    continue;
                }

                if binding.registration.suppress {
                    decision.swallow = true;
                    self.suppressed.insert(key_name.clone());
                }

                match binding.registration.trigger_mode {
                    TriggerMode::Toggle => {
                        if binding.debouncer.should_trigger_at(ts) {
                            decision.events.push(HotkeyEvent {
                                binding_id: binding.registration.id.clone(),
                                action: binding.registration.action.clone(),
                                kind: HotkeyEventKind::Triggered,
                                timestamp_secs: ts,
                            });
                        }
                    }
                    TriggerMode::Hold => {
                        let press = HotkeyEvent {
                            binding_id: binding.registration.id.clone(),
                            action: binding.registration.action.clone(),
                            kind: HotkeyEventKind::Pressed,
                            timestamp_secs: ts,
                        };
                        self.active_holds.insert(key_name.clone(), press.clone());
                        decision.events.push(press);
                    }
                    TriggerMode::DoubleTap => {
                        if binding.double_tap.on_target_press(ts) {
                            decision.events.push(HotkeyEvent {
                                binding_id: binding.registration.id.clone(),
                                action: binding.registration.action.clone(),
                                kind: HotkeyEventKind::DoubleTapped,
                                timestamp_secs: ts,
                            });
                        }
                    }
                }
                break;
            }
        } else {
            if keyboard
                && self
                    .last_down
                    .as_ref()
                    .is_some_and(|(key, _)| key == &key_name)
            {
                self.last_down = None;
            }
            self.pressed_keys.remove(&key_name);

            for binding in &mut self.bindings {
                if binding.registration.trigger_mode == TriggerMode::DoubleTap
                    && binding.parsed.main_key.as_deref() == Some(key_name.as_str())
                {
                    binding.double_tap.on_target_release(ts);
                }
            }

            decision.swallow = self.suppressed.remove(&key_name);
            if let Some(press) = self.active_holds.remove(&key_name) {
                decision.events.push(HotkeyEvent {
                    kind: HotkeyEventKind::Released,
                    timestamp_secs: ts,
                    ..press
                });
            }
        }

        decision
    }
}

/// Callback invoked whenever a global hotkey backend matches a binding.
pub type HotkeyCallback = Arc<dyn Fn(HotkeyEvent) + Send + Sync>;

/// Only held strongly by an active, opted-in Walkthrough session.
pub type WalkthroughClick = dyn Fn(i32, i32) + Send + Sync;

const NO_CLICK_MONITOR: &str = if cfg!(any(windows, target_os = "macos")) {
    "Auto Mode couldn't watch for clicks. You can still use Snap."
} else {
    "Auto Mode couldn't watch for clicks. Recording continues in manual mode."
};

/// macOS installs its own AppKit monitors for the session. Windows and the
/// fake backend already own a mouse listener and keep only a weak callback.
#[derive(Default)]
pub struct WalkthroughObservation {
    stop: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for WalkthroughObservation {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

/// Abstract global hotkey hook backend.
pub trait HotkeyBackend: Send + Sync {
    fn install(&self, callback: HotkeyCallback) -> PlatformResult<()>;
    fn uninstall(&self) -> PlatformResult<()>;
    fn is_installed(&self) -> bool;
    fn register_binding(&self, binding: HotkeyRegistration) -> PlatformResult<()>;
    fn unregister_binding(&self, id: &str) -> PlatformResult<bool>;
    fn clear_bindings(&self) -> PlatformResult<()>;
    fn set_enabled(&self, enabled: bool);
    fn is_enabled(&self) -> bool;
    fn supports_mouse_buttons(&self) -> bool;
    /// Only for interactive Auto Mode. May request screen capture access.
    /// Physical clicks outside this process pass through unchanged.
    fn observe_walkthrough_clicks(
        &self,
        _callback: std::sync::Weak<WalkthroughClick>,
    ) -> Result<WalkthroughObservation, &'static str> {
        Err(NO_CLICK_MONITOR)
    }
    /// Let shortcut editors receive keys normally consumed by the global hook.
    fn set_capturing(&self, _capturing: bool) {}
    /// Queue a non-disruptive hook refresh on platforms where hooks can expire.
    fn refresh_keyboard(&self) {}
}

/// Deterministic in-memory fake [`HotkeyBackend`] for unit and integration tests.
pub struct FakeHotkeyBackend {
    inner: Mutex<FakeHotkeyState>,
}

struct FakeHotkeyState {
    clicks: Option<std::sync::Weak<WalkthroughClick>>,
    screen_access_denied: bool,
    installed: bool,
    callback: Option<HotkeyCallback>,
    matcher: HotkeyMatcher,
    recorded: Vec<HotkeyEvent>,
    supports_mouse: bool,
}

impl FakeHotkeyBackend {
    #[must_use]
    pub fn new(vocabulary: Vocabulary) -> Self {
        Self {
            inner: Mutex::new(FakeHotkeyState {
                clicks: None,
                screen_access_denied: false,
                installed: false,
                callback: None,
                matcher: HotkeyMatcher::new(vocabulary),
                recorded: Vec::new(),
                supports_mouse: true,
            }),
        }
    }

    /// Simulate a working keyboard backend without an available mouse hook.
    pub fn set_mouse_available(&self, available: bool) {
        let mut state = self.inner.lock().expect("lock fake hotkey backend");
        state.supports_mouse = available;
        if !available {
            state.clicks = None;
        }
    }

    /// Simulate a denied macOS Screen Recording preflight on Auto Mode startup.
    pub fn deny_walkthrough_screen_access(&self) {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .screen_access_denied = true;
    }

    pub fn inject_walkthrough_click(&self, x: i32, y: i32) -> bool {
        let click = self
            .inner
            .lock()
            .expect("lock fake hotkey backend")
            .clicks
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        if let Some(click) = click {
            click(x, y);
            return true;
        }
        false
    }

    /// Injects a synthetic raw input event into the fake backend, running the full matcher
    /// and forwarding any emitted [`HotkeyEvent`]s to the installed callback.
    pub fn inject_event(&self, event: RawInputEvent) -> MatchDecision {
        let (decision, callback) = {
            let mut guard = self.inner.lock().expect("lock fake hotkey backend");
            if !guard.installed {
                return MatchDecision::default();
            }
            let decision = guard.matcher.process(event);
            guard.recorded.extend(decision.events.iter().cloned());
            (decision, guard.callback.clone())
        };
        if let Some(cb) = callback {
            for ev in &decision.events {
                cb(ev.clone());
            }
        }
        decision
    }

    /// Returns and clears all events emitted since the previous drain.
    pub fn drain_events(&self) -> Vec<HotkeyEvent> {
        let mut guard = self.inner.lock().expect("lock fake hotkey backend");
        std::mem::take(&mut guard.recorded)
    }
}

impl HotkeyBackend for FakeHotkeyBackend {
    fn observe_walkthrough_clicks(
        &self,
        callback: std::sync::Weak<WalkthroughClick>,
    ) -> Result<WalkthroughObservation, &'static str> {
        let mut state = self.inner.lock().expect("lock fake hotkey backend");
        if state.screen_access_denied {
            return Err(crate::capture::MACOS_SCREEN_ACCESS);
        }
        if !state.supports_mouse {
            return Err(NO_CLICK_MONITOR);
        }
        state.clicks = Some(callback);
        Ok(WalkthroughObservation::default())
    }

    fn install(&self, callback: HotkeyCallback) -> PlatformResult<()> {
        let mut guard = self.inner.lock().expect("lock fake hotkey backend");
        guard.callback = Some(callback);
        guard.installed = true;
        Ok(())
    }

    fn uninstall(&self) -> PlatformResult<()> {
        let mut guard = self.inner.lock().expect("lock fake hotkey backend");
        guard.installed = false;
        guard.callback = None;
        Ok(())
    }

    fn is_installed(&self) -> bool {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .installed
    }

    fn register_binding(&self, binding: HotkeyRegistration) -> PlatformResult<()> {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .matcher
            .register(binding)
    }

    fn unregister_binding(&self, id: &str) -> PlatformResult<bool> {
        Ok(self
            .inner
            .lock()
            .expect("lock fake hotkey backend")
            .matcher
            .unregister(id))
    }

    fn clear_bindings(&self) -> PlatformResult<()> {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .matcher
            .clear();
        Ok(())
    }

    fn set_enabled(&self, enabled: bool) {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .matcher
            .set_enabled(enabled);
    }

    fn is_enabled(&self) -> bool {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .matcher
            .is_enabled()
    }

    fn set_capturing(&self, capturing: bool) {
        // Fail open if a webview disappears without closing the editor.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .matcher
            .capture_until =
            capturing.then(|| std::time::Instant::now() + std::time::Duration::from_secs(15));
    }

    fn supports_mouse_buttons(&self) -> bool {
        self.inner
            .lock()
            .expect("lock fake hotkey backend")
            .supports_mouse
    }
}

/// Portable stub hotkey backend for unsupported desktop environments.
#[derive(Debug, Default)]
pub struct StubHotkeyBackend {
    enabled: Mutex<bool>,
}

impl HotkeyBackend for StubHotkeyBackend {
    fn install(&self, _callback: HotkeyCallback) -> PlatformResult<()> {
        Err(PlatformError::Unavailable(
            "Global hotkeys are not supported on this platform.".to_owned(),
        ))
    }

    fn uninstall(&self) -> PlatformResult<()> {
        Ok(())
    }

    fn is_installed(&self) -> bool {
        false
    }

    fn register_binding(&self, _binding: HotkeyRegistration) -> PlatformResult<()> {
        Ok(())
    }

    fn unregister_binding(&self, _id: &str) -> PlatformResult<bool> {
        Ok(false)
    }

    fn clear_bindings(&self) -> PlatformResult<()> {
        Ok(())
    }

    fn set_enabled(&self, enabled: bool) {
        *self.enabled.lock().expect("lock stub hotkey enabled") = enabled;
    }

    fn is_enabled(&self) -> bool {
        *self.enabled.lock().expect("lock stub hotkey enabled")
    }

    fn supports_mouse_buttons(&self) -> bool {
        false
    }
}

/// Maps a Win32 virtual-key code (`VK_*`) to its canonical OpenWhisper key name, covering
/// standard navigation/editing keys, digits/letters, numpad, F1–F24, OEM punctuation
/// (`VK_OEM_1..7`, `PLUS`/`COMMA`/`MINUS`/`PERIOD`), Lock/PrintScreen/Pause/Apps, and media keys.
#[must_use]
pub fn win32_vk_to_key_name(vk: u32) -> Option<String> {
    let name = match vk {
        0x08 => "backspace",
        0x09 => "tab",
        0x0D => "enter",
        0x10 | 0xA0 | 0xA1 => "shift",
        0x11 | 0xA2 | 0xA3 => "ctrl",
        0x12 | 0xA4 | 0xA5 => "alt",
        0x13 => "pause",
        0x14 => "caps lock",
        0x1B => "escape",
        0x20 => "space",
        0x21 => "page up",
        0x22 => "page down",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x2C => "print screen",
        0x2D => "insert",
        0x2E => "delete",
        0x5B | 0x5C => "win",
        0x5D => "menu",
        0x6A => "kp *",
        0x6B => "kp +",
        0x6D => "kp -",
        0x6E => "kp .",
        0x6F => "kp /",
        0x90 => "num lock",
        0x91 => "scroll lock",
        0xAD => "volume mute",
        0xAE => "volume down",
        0xAF => "volume up",
        0xB0 => "media next",
        0xB1 => "media previous",
        0xB2 => "media stop",
        0xB3 => "media play pause",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        0x30..=0x39 => return Some((vk as u8 as char).to_string()),
        0x41..=0x5A => return Some(((vk as u8 as char).to_ascii_lowercase()).to_string()),
        0x60..=0x69 => return Some(format!("kp {}", vk - 0x60)),
        0x70..=0x87 => return Some(format!("f{}", vk - 0x6F)),
        _ => return None,
    };
    Some(name.to_owned())
}

/// Map both edges of a keypad press to the same physical key, even if
/// Num Lock changes between them. A virtual key alone is ambiguous.
#[cfg(any(windows, test))]
fn win32_hook_key_name(vk: u32, scan_code: u32, extended: bool) -> Option<String> {
    if extended && vk == 0x0D {
        return Some("kp enter".to_owned());
    }
    if !extended
        && let Some(&(_, _, _, physical)) = WINDOWS_KEYPAD_NAVIGATION
            .iter()
            .find(|&&(scan, code, _, _)| scan == scan_code && code == vk)
    {
        return Some(physical.to_owned());
    }
    win32_vk_to_key_name(vk)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32_hook {
    use std::cell::RefCell;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED,
        LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
        PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_QUIT,
        WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };

    use super::{
        HotkeyBackend, HotkeyCallback, HotkeyMatcher, HotkeyRegistration, MouseButton,
        RawInputEvent, Vocabulary, win32_hook_key_name,
    };
    use crate::error::{PlatformError, PlatformResult};

    const SYNC_KEYPAD: u32 = WM_USER + 44;
    const REFRESH: u32 = WM_USER + 45;
    const KEYPAD_ACTIONS: [(i32, &str); 2] = [(0x4F57, "record_toggle"), (0x4F58, "cancel")];
    type Reservations = [Option<(u32, u32)>; KEYPAD_ACTIONS.len()];

    // The hook thread owns both registrations. Release changed keys before
    // claiming new ones so swapping Record and Cancel works in a single pass.
    fn sync_keypad(shared: &HookShared, active: &mut Reservations) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        };
        let Ok(matcher) = shared.matcher.lock() else {
            return;
        };
        let desired = KEYPAD_ACTIONS.map(|(_, action)| matcher.keypad_reservation(action));
        drop(matcher);
        for (i, (id, _)) in KEYPAD_ACTIONS.into_iter().enumerate() {
            if desired[i] != active[i] && active[i].take().is_some() {
                // SAFETY: Null HWND selects this thread's own hotkey registration.
                unsafe { UnregisterHotKey(ptr::null_mut(), id) };
            }
        }
        for (i, (id, action)) in KEYPAD_ACTIONS.into_iter().enumerate() {
            let Some((mods, vk)) = desired[i] else {
                continue;
            };
            if active[i].is_some() {
                continue;
            }
            // SAFETY: The validated keypad VK is registered on the current message queue.
            if unsafe { RegisterHotKey(ptr::null_mut(), id, mods | MOD_NOREPEAT, vk) } != 0 {
                active[i] = desired[i];
                tracing::info!(action, "Windows keypad fallback registered");
            } else {
                tracing::warn!(
                    action,
                    "Keypad shortcut already reserved or unavailable, using the keyboard hook"
                );
            }
        }
    }

    const REFRESH_MS: u32 = 300_000;

    struct HookShared {
        mouse_installed: AtomicBool,
        clicks: Mutex<Option<std::sync::Weak<super::WalkthroughClick>>>,
        matcher: Mutex<HotkeyMatcher>,
        callback: Mutex<Option<HotkeyCallback>>,
        start_time: Instant,
    }

    thread_local! {
        static THREAD_SHARED: RefCell<Option<Arc<HookShared>>> = const { RefCell::new(None) };
    }

    // SAFETY: Win32 `WH_KEYBOARD_LL` hook procedure installed via `SetWindowsHookExW`;
    // `lparam` points to `KBDLLHOOKSTRUCT` when `code >= 0` and unhandled events chain to `CallNextHookEx`.
    unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let pressed = match wparam as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
                WM_KEYUP | WM_SYSKEYUP => Some(false),
                _ => None,
            };
            if let Some(is_pressed) = pressed {
                // SAFETY: Win32 guarantees `lparam` points to a valid `KBDLLHOOKSTRUCT` when `code >= 0`.
                let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
                if let Some(key_name) = win32_hook_key_name(
                    info.vkCode,
                    info.scanCode,
                    info.flags & LLKHF_EXTENDED != 0,
                ) {
                    let swallow = dispatch_raw(|now| RawInputEvent::Key {
                        key: key_name,
                        pressed: is_pressed,
                        injected: (info.flags & LLKHF_INJECTED) != 0,
                        extra_info: info.dwExtraInfo,
                        timestamp_secs: now,
                    });
                    if swallow {
                        return 1;
                    }
                }
            }
        }
        // SAFETY: Forwarding to the next hook in the chain as required by Win32.
        unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
    }

    // SAFETY: Win32 `WH_MOUSE_LL` hook procedure installed via `SetWindowsHookExW`;
    // `lparam` points to `MSLLHOOKSTRUCT` when `code >= 0` and unhandled events chain to `CallNextHookEx`.
    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam != 0 {
            // SAFETY: Win32 guarantees `lparam` points to a valid `MSLLHOOKSTRUCT` when `code >= 0`.
            let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetWindowThreadProcessId, WM_LBUTTONUP, WM_RBUTTONUP, WindowFromPoint,
            };
            if matches!(wparam as u32, WM_LBUTTONUP | WM_RBUTTONUP)
                && info.flags & LLMHF_INJECTED == 0
                && let Some(click) = THREAD_SHARED.with(|cell| {
                    let shared = cell.borrow();
                    let clicks = shared.as_ref()?.clicks.try_lock().ok()?;
                    clicks.as_ref()?.upgrade()
                })
            {
                // SAFETY: The point is copied from the hook. The borrowed HWND is
                // only queried for its process ID, with valid local output storage.
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(WindowFromPoint(info.pt), &mut pid) };
                if pid != 0 && pid != std::process::id() {
                    click(info.pt.x, info.pt.y);
                }
            }
            let event = match wparam as u32 {
                WM_MBUTTONDOWN => Some((MouseButton::Mouse3, true)),
                WM_MBUTTONUP => Some((MouseButton::Mouse3, false)),
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    let is_pressed = (wparam as u32) == WM_XBUTTONDOWN;
                    let xbutton = (info.mouseData >> 16) & 0xFFFF;
                    match xbutton {
                        1 => Some((MouseButton::Mouse4, is_pressed)),
                        2 => Some((MouseButton::Mouse5, is_pressed)),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some((btn, is_pressed)) = event {
                let swallow = dispatch_raw(|now| RawInputEvent::MouseButton {
                    button: btn,
                    pressed: is_pressed,
                    injected: (info.flags & LLMHF_INJECTED) != 0,
                    extra_info: info.dwExtraInfo,
                    timestamp_secs: now,
                });
                if swallow {
                    return 1;
                }
            }
        }
        // SAFETY: Forwarding to the next hook in the chain as required by Win32.
        unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
    }

    fn dispatch_raw<F: FnOnce(f64) -> RawInputEvent>(make_event: F) -> bool {
        let shared = THREAD_SHARED.with(|cell| cell.borrow().clone());
        let Some(shared) = shared else {
            return false;
        };
        let now = shared.start_time.elapsed().as_secs_f64();
        let event = make_event(now);
        let decision = {
            let Ok(mut matcher) = shared.matcher.lock() else {
                return false;
            };
            if let RawInputEvent::Key {
                key, pressed: true, ..
            } = &event
                && matcher.canonical_modifier(key).is_none()
                && matcher
                    .bindings
                    .iter()
                    .any(|b| b.parsed.main_key.as_ref() == Some(key))
            {
                // SAFETY: Read-only queries for modifier virtual keys only. These keys
                // precede this non-modifier event in the low-level hook queue.
                matcher.sync_windows_modifiers(|vk| unsafe {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) < 0
                });
            }
            matcher.process(event)
        };
        if !decision.events.is_empty()
            && let Ok(cb_guard) = shared.callback.lock()
            && let Some(cb) = cb_guard.as_ref()
        {
            for ev in decision.events {
                cb(ev);
            }
        }
        decision.swallow
    }

    struct HookThread {
        handle: JoinHandle<()>,
        thread_id: Arc<AtomicU32>,
    }

    /// Windows `WH_KEYBOARD_LL` + `WH_MOUSE_LL` global hotkey backend.
    /// Hooks are installed and torn down cleanly on a dedicated Win32 message-loop thread.
    pub struct WindowsHotkeyBackend {
        shared: Arc<HookShared>,
        installed: Arc<AtomicBool>,
        worker: Mutex<Option<HookThread>>,
    }

    impl Default for WindowsHotkeyBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WindowsHotkeyBackend {
        fn post(&self, message: u32) {
            if let Some(worker) = self.worker.lock().expect("lock hotkey worker").as_ref() {
                let tid = worker.thread_id.load(Ordering::SeqCst);
                if tid != 0 {
                    // SAFETY: A private message with no pointers goes only to our hook thread.
                    unsafe { PostThreadMessageW(tid, message, 0, 0) };
                }
            }
        }

        #[must_use]
        pub fn new() -> Self {
            Self {
                shared: Arc::new(HookShared {
                    mouse_installed: AtomicBool::new(false),
                    clicks: Mutex::new(None),
                    matcher: Mutex::new(HotkeyMatcher::new(Vocabulary::Windows)),
                    callback: Mutex::new(None),
                    start_time: Instant::now(),
                }),
                installed: Arc::new(AtomicBool::new(false)),
                worker: Mutex::new(None),
            }
        }
    }

    impl Drop for WindowsHotkeyBackend {
        fn drop(&mut self) {
            let _ = self.uninstall();
        }
    }

    impl HotkeyBackend for WindowsHotkeyBackend {
        fn observe_walkthrough_clicks(
            &self,
            callback: std::sync::Weak<super::WalkthroughClick>,
        ) -> Result<super::WalkthroughObservation, &'static str> {
            // The keyboard hook can be installed even when WH_MOUSE_LL failed.
            if !self.is_installed() || !self.shared.mouse_installed.load(Ordering::SeqCst) {
                return Err(super::NO_CLICK_MONITOR);
            }
            *self.shared.clicks.lock().expect("lock walkthrough clicks") = Some(callback);
            Ok(super::WalkthroughObservation::default())
        }

        fn install(&self, callback: HotkeyCallback) -> PlatformResult<()> {
            self.uninstall()?;
            *self.shared.callback.lock().expect("lock hotkey callback") = Some(callback);

            let (ready_tx, ready_rx) = mpsc::channel::<PlatformResult<()>>();
            let shared = Arc::clone(&self.shared);
            let installed = Arc::clone(&self.installed);
            let thread_id = Arc::new(AtomicU32::new(0));
            let thread_id_worker = Arc::clone(&thread_id);

            let handle = thread::Builder::new()
                .name("ow-hotkey-hook".to_owned())
                .spawn(move || {
                    THREAD_SHARED.with(|cell| {
                        *cell.borrow_mut() = Some(Arc::clone(&shared));
                    });

                    // Ensure this thread has a Win32 message queue before signaling ready.
                    // SAFETY: Zero-initializing POD `MSG` and calling `PeekMessageW` on the current thread.
                    let mut msg: MSG = unsafe { std::mem::zeroed() };
                    // SAFETY: Creating the thread's message queue before hooks or WM_QUIT.
                    unsafe {
                        PeekMessageW(&mut msg, ptr::null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
                        thread_id_worker.store(GetCurrentThreadId(), Ordering::SeqCst);
                    }

                    // SAFETY: `GetModuleHandleW(null)` returns the current executable module handle.
                    let module = unsafe { GetModuleHandleW(ptr::null()) };
                    // SAFETY: Installing global low-level keyboard hook on this thread's message loop.
                    let mut kb_hook: HHOOK = unsafe {
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0)
                    };
                    if kb_hook.is_null() {
                        // SAFETY: Reading Win32 last error after failed hook install.
                        let code = unsafe { GetLastError() };
                        let _ = ready_tx.send(Err(PlatformError::OsError {
                            operation: "SetWindowsHookExW(WH_KEYBOARD_LL)",
                            code: Some(code as i32),
                            message: std::io::Error::from_raw_os_error(code as i32).to_string(),
                        }));
                        THREAD_SHARED.with(|cell| *cell.borrow_mut() = None);
                        return;
                    }

                    // Install mouse side-button hook (best-effort if no mouse bindings exist, but always active).
                    // SAFETY: Installing global low-level mouse hook on this thread's message loop.
                    let mouse_hook: HHOOK =
                        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) };
                    shared
                        .mouse_installed
                        .store(!mouse_hook.is_null(), Ordering::SeqCst);

                    let mut reserved = [None; KEYPAD_ACTIONS.len()];
                    sync_keypad(&shared, &mut reserved);
                    installed.store(true, Ordering::SeqCst);
                    let _ = ready_tx.send(Ok(()));

                    // SAFETY: Standard Win32 message loop terminating cleanly on `WM_QUIT`.
                    unsafe {
                        // Windows can silently drop low-level hooks. Reinstall on
                        // this same thread, retaining bindings, held releases and the
                        // old hook until a replacement has been installed successfully.
                        use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, WM_HOTKEY};
                        let mut capture_timer = 0;
                        let mut timer = SetTimer(ptr::null_mut(), 0, REFRESH_MS, None);
                        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                            if msg.message == WM_HOTKEY
                                && let Some(&(_, action)) = KEYPAD_ACTIONS
                                    .iter()
                                    .find(|(id, _)| msg.wParam == *id as usize)
                            {
                                let combo =
                                    (msg.lParam as u32 & 0xF, (msg.lParam as u32 >> 16) & 0xFFFF);
                                let now = shared.start_time.elapsed().as_secs_f64();
                                let event = shared
                                    .matcher
                                    .lock()
                                    .ok()
                                    .and_then(|mut m| m.reserved_keypad(action, combo, now));
                                if let Some(event) = event
                                    && let Some(cb) =
                                        shared.callback.lock().ok().and_then(|cb| cb.clone())
                                {
                                    cb(event);
                                }
                                continue;
                            }
                            if msg.message == SYNC_KEYPAD
                                || (msg.message == WM_TIMER && msg.wParam == capture_timer)
                            {
                                if capture_timer != 0 {
                                    KillTimer(ptr::null_mut(), capture_timer);
                                    capture_timer = 0;
                                }
                                sync_keypad(&shared, &mut reserved);
                                if shared.matcher.lock().is_ok_and(|m| {
                                    m.capture_until.is_some_and(|t| Instant::now() < t)
                                }) {
                                    capture_timer = SetTimer(ptr::null_mut(), 0, 15_100, None);
                                }
                                continue;
                            }
                            if msg.message == REFRESH
                                || (msg.message == WM_TIMER && msg.wParam == timer)
                            {
                                sync_keypad(&shared, &mut reserved);
                                let now = shared.start_time.elapsed().as_secs_f64();
                                let held = shared
                                    .matcher
                                    .lock()
                                    .is_ok_and(|m| m.keyboard_hold_active(now));
                                let mut delay = 1_000;
                                if !held {
                                    let next = SetWindowsHookExW(
                                        WH_KEYBOARD_LL,
                                        Some(keyboard_proc),
                                        module,
                                        0,
                                    );
                                    if !next.is_null() {
                                        UnhookWindowsHookEx(kb_hook);
                                        kb_hook = next;
                                        delay = REFRESH_MS;
                                    } else {
                                        delay = 10_000;
                                        tracing::warn!(
                                            "Could not refresh the keyboard hook, retrying"
                                        );
                                    }
                                }
                                timer = SetTimer(ptr::null_mut(), timer, delay, None);
                                continue;
                            }
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        for (i, (id, _)) in KEYPAD_ACTIONS.into_iter().enumerate() {
                            if reserved[i].is_some() {
                                windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(
                                    ptr::null_mut(),
                                    id,
                                );
                            }
                        }
                        shared.mouse_installed.store(false, Ordering::SeqCst);
                        if !mouse_hook.is_null() {
                            UnhookWindowsHookEx(mouse_hook);
                        }
                        UnhookWindowsHookEx(kb_hook);
                    }

                    installed.store(false, Ordering::SeqCst);
                    THREAD_SHARED.with(|cell| *cell.borrow_mut() = None);
                })
                .map_err(|err| {
                    PlatformError::Hotkey(format!("failed to spawn hook thread: {err}"))
                })?;

            match ready_rx.recv() {
                Ok(Ok(())) => {
                    *self.worker.lock().expect("lock hotkey worker") =
                        Some(HookThread { handle, thread_id });
                    Ok(())
                }
                Ok(Err(err)) => {
                    let _ = handle.join();
                    Err(err)
                }
                Err(_) => {
                    let _ = handle.join();
                    Err(PlatformError::Hotkey(
                        "hotkey hook thread exited before signaling ready".to_owned(),
                    ))
                }
            }
        }

        fn uninstall(&self) -> PlatformResult<()> {
            let worker = self.worker.lock().expect("lock hotkey worker").take();
            if let Some(worker) = worker {
                let tid = worker.thread_id.load(Ordering::SeqCst);
                if tid != 0 {
                    // SAFETY: Posting `WM_QUIT` to our own hook thread to terminate `GetMessageW`.
                    unsafe {
                        PostThreadMessageW(tid, WM_QUIT, 0, 0);
                    }
                }
                let _ = worker.handle.join();
            }
            self.installed.store(false, Ordering::SeqCst);
            *self.shared.callback.lock().expect("lock hotkey callback") = None;
            Ok(())
        }

        fn is_installed(&self) -> bool {
            self.installed.load(Ordering::SeqCst)
        }

        fn register_binding(&self, binding: HotkeyRegistration) -> PlatformResult<()> {
            let sync_keypad = KEYPAD_ACTIONS
                .iter()
                .any(|(_, action)| binding.action == *action);
            self.shared
                .matcher
                .lock()
                .expect("lock hotkey matcher")
                .register(binding)?;
            if sync_keypad {
                self.post(SYNC_KEYPAD);
            }
            Ok(())
        }

        fn unregister_binding(&self, id: &str) -> PlatformResult<bool> {
            let removed = self
                .shared
                .matcher
                .lock()
                .expect("lock hotkey matcher")
                .unregister(id);
            if removed {
                self.post(SYNC_KEYPAD);
            }
            Ok(removed)
        }

        fn clear_bindings(&self) -> PlatformResult<()> {
            self.shared
                .matcher
                .lock()
                .expect("lock hotkey matcher")
                .clear();
            self.post(SYNC_KEYPAD);
            Ok(())
        }

        fn set_enabled(&self, enabled: bool) {
            self.shared
                .matcher
                .lock()
                .expect("lock hotkey matcher")
                .set_enabled(enabled);
            self.post(SYNC_KEYPAD);
        }

        fn is_enabled(&self) -> bool {
            self.shared
                .matcher
                .lock()
                .expect("lock hotkey matcher")
                .is_enabled()
        }

        fn refresh_keyboard(&self) {
            self.post(REFRESH);
        }

        fn set_capturing(&self, capturing: bool) {
            // Fail open if a webview disappears without closing the editor.
            self.shared
                .matcher
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .capture_until =
                capturing.then(|| std::time::Instant::now() + std::time::Duration::from_secs(15));
            self.post(SYNC_KEYPAD);
        }

        fn supports_mouse_buttons(&self) -> bool {
            true
        }
    }

    #[test]
    fn keyboard_hook_alone_cannot_receive_walkthrough_clicks() {
        let backend = WindowsHotkeyBackend::new();
        // Only exercise the published availability flags. Never install an OS hook.
        backend.installed.store(true, Ordering::SeqCst);
        let clicks: Arc<super::WalkthroughClick> = Arc::new(|_, _| {});
        assert!(
            backend
                .observe_walkthrough_clicks(Arc::downgrade(&clicks))
                .is_err()
        );
        backend.shared.mouse_installed.store(true, Ordering::SeqCst);
        assert!(
            backend
                .observe_walkthrough_clicks(Arc::downgrade(&clicks))
                .is_ok()
        );
    }
}

#[cfg(windows)]
pub use win32_hook::WindowsHotkeyBackend;

// ---------------------------------------------------------------------------
// Cross-Platform Backend Status & Keycode / Keysym Mappings
// ---------------------------------------------------------------------------

/// Runtime availability and diagnostic status for a global hotkey backend (A06-61).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyBackendStatus {
    pub available: bool,
    pub backend_name: String,
    pub error: String,
}

/// Maps a canonical OpenWhisper main key name to its X11 keysym (`_x11_key_grab.py` / A06-18/19).
#[must_use]
pub fn x11_keysym_for(main_key: &str) -> Option<u32> {
    let normalized = main_key.trim().to_ascii_lowercase().replace("kp_", "kp ");
    let sym = match normalized.as_str() {
        // Keypad keysyms (`_X11_KEYPAD_NAMES`)
        "kp enter" => 0xFF8D,
        "kp *" => 0xFFAA,
        "kp +" => 0xFFAB,
        "kp -" => 0xFFAD,
        "kp ." => 0xFFAE,
        "kp /" => 0xFFAF,
        "kp 0" => 0xFFB0,
        "kp 1" => 0xFFB1,
        "kp 2" => 0xFFB2,
        "kp 3" => 0xFFB3,
        "kp 4" => 0xFFB4,
        "kp 5" => 0xFFB5,
        "kp 6" => 0xFFB6,
        "kp 7" => 0xFFB7,
        "kp 8" => 0xFFB8,
        "kp 9" => 0xFFB9,
        // Navigation and editing keys
        "backspace" => 0xFF08,
        "tab" => 0xFF09,
        "enter" | "return" => 0xFF0D,
        "esc" | "escape" => 0xFF1B,
        "space" => 0x0020,
        "home" => 0xFF50,
        "left" => 0xFF51,
        "up" => 0xFF52,
        "right" => 0xFF53,
        "down" => 0xFF54,
        "page_up" | "page up" => 0xFF55,
        "page_down" | "page down" => 0xFF56,
        "end" => 0xFF57,
        "insert" => 0xFF63,
        "delete" => 0xFFFF,
        other => {
            if let Some(rest) = other.strip_prefix('f')
                && let Ok(n) = rest.parse::<u32>()
                && (1..=24).contains(&n)
            {
                return Some(0xFFBD + n);
            }
            if other.len() == 1 {
                let ch = other.as_bytes()[0];
                if (0x21..=0x7E).contains(&ch) {
                    return Some(u32::from(ch));
                }
            }
            return None;
        }
    };
    Some(sym)
}

/// Formats an OpenWhisper hotkey string into a Hyprland `(modifiers, keysym)` pair (A06-24).
///
/// Mouse-button bindings are rejected per A06-62 (`"Unsupported shortcut: <hotkey>"`).
pub fn format_hyprland_bind(hotkey: &str) -> PlatformResult<(String, String)> {
    let normalized = normalize_hotkey(hotkey, Vocabulary::Pynput);
    let parsed = parse_hotkey(&normalized, Vocabulary::Pynput);
    let Some(main_key) = parsed.main_key.as_deref() else {
        return Err(PlatformError::InvalidInput(format!(
            "Unsupported shortcut: {hotkey}"
        )));
    };
    if is_mouse_key(Some(main_key)) {
        return Err(PlatformError::Hotkey(format!(
            "Unsupported shortcut: {hotkey}"
        )));
    }

    let mut mods = Vec::new();
    for (canon, hypr) in [
        ("cmd", "SUPER"),
        ("ctrl", "CTRL"),
        ("alt", "ALT"),
        ("shift", "SHIFT"),
    ] {
        if parsed.modifiers.contains(canon) {
            mods.push(hypr);
        }
    }

    let key = match main_key {
        "kp *" => "KP_Multiply".to_owned(),
        "kp +" => "KP_Add".to_owned(),
        "kp -" => "KP_Subtract".to_owned(),
        "kp ." => "KP_Decimal".to_owned(),
        "kp /" => "KP_Divide".to_owned(),
        "kp enter" => "KP_Enter".to_owned(),
        "esc" | "escape" => "Escape".to_owned(),
        "enter" | "return" => "Return".to_owned(),
        "space" => "space".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "BackSpace".to_owned(),
        "delete" => "Delete".to_owned(),
        "insert" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "page_up" | "page up" => "Prior".to_owned(),
        "page_down" | "page down" => "Next".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        other => {
            if let Some(digit) = other.strip_prefix("kp ")
                && digit.len() == 1
                && digit.as_bytes()[0].is_ascii_digit()
            {
                format!("KP_{digit}")
            } else if let Some(rest) = other.strip_prefix('f')
                && let Ok(n) = rest.parse::<u32>()
                && (1..=24).contains(&n)
            {
                format!("F{n}")
            } else if other.len() == 1 && other.as_bytes()[0].is_ascii_graphic() {
                other.to_ascii_lowercase()
            } else {
                return Err(PlatformError::Hotkey(format!(
                    "Unsupported shortcut: {hotkey}"
                )));
            }
        }
    };

    Ok((mods.join(" "), key))
}

/// Computes the Hyprland modmask bitfield matching `hyprctl binds -j` (`modmask` field).
#[must_use]
pub fn hyprland_modmask(modifiers: &BTreeSet<String>) -> u32 {
    let mut mask = 0u32;
    if modifiers.contains("shift") {
        mask |= 1;
    }
    if modifiers.contains("ctrl") {
        mask |= 4;
    }
    if modifiers.contains("alt") {
        mask |= 8;
    }
    if modifiers.contains("cmd") {
        mask |= 64;
    }
    mask
}

/// Checks whether `hyprctl binds -j` JSON already contains a non-OpenWhisper bind for `(modmask, key)`.
fn hyprland_bind_already_owned(binds_json: &str, modmask: u32, key: &str) -> bool {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(binds_json.trim()) else {
        return false;
    };
    let key_lower = key.to_ascii_lowercase();
    arr.iter().any(|entry| {
        let desc = entry
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let arg = entry
            .get("arg")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        // Our own binds carry `OpenWhisper` in their description or D-Bus destination.
        if desc.starts_with("OpenWhisper:") || arg.contains("org.openwhisper.OpenWhisper") {
            return false;
        }
        let existing_mask = entry
            .get("modmask")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(u64::MAX);
        let existing_key = entry
            .get("key")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        existing_mask == u64::from(modmask) && existing_key.eq_ignore_ascii_case(&key_lower)
    })
}

/// Maps a canonical OpenWhisper main key to its macOS Carbon ANSI virtual keycode (A06-17).
#[must_use]
pub fn macos_keycode_for(main_key: &str) -> Option<u32> {
    let key = main_key.trim().to_ascii_lowercase().replace("kp_", "kp ");
    let code = match key.as_str() {
        "a" => 0x00,
        "s" => 0x01,
        "d" => 0x02,
        "f" => 0x03,
        "h" => 0x04,
        "g" => 0x05,
        "z" => 0x06,
        "x" => 0x07,
        "c" => 0x08,
        "v" => 0x09,
        "b" => 0x0B,
        "q" => 0x0C,
        "w" => 0x0D,
        "e" => 0x0E,
        "r" => 0x0F,
        "y" => 0x10,
        "t" => 0x11,
        "1" => 0x12,
        "2" => 0x13,
        "3" => 0x14,
        "4" => 0x15,
        "6" => 0x16,
        "5" => 0x17,
        "=" => 0x18,
        "9" => 0x19,
        "7" => 0x1A,
        "-" => 0x1B,
        "8" => 0x1C,
        "0" => 0x1D,
        "]" => 0x1E,
        "o" => 0x1F,
        "u" => 0x20,
        "[" => 0x21,
        "i" => 0x22,
        "p" => 0x23,
        "enter" | "return" => 0x24,
        "l" => 0x25,
        "j" => 0x26,
        "'" => 0x27,
        "k" => 0x28,
        ";" => 0x29,
        "\\" => 0x2A,
        "," => 0x2B,
        "/" => 0x2C,
        "n" => 0x2D,
        "m" => 0x2E,
        "." => 0x2F,
        "tab" => 0x30,
        "space" => 0x31,
        "`" => 0x32,
        "backspace" => 0x33,
        "esc" | "escape" => 0x35,
        // Keypad ANSI codes
        "kp ." => 0x41,
        "kp *" => 0x43,
        "kp +" => 0x45,
        "kp /" => 0x4B,
        "kp enter" => 0x4C,
        "kp -" => 0x4E,
        "kp 0" => 0x52,
        "kp 1" => 0x53,
        "kp 2" => 0x54,
        "kp 3" => 0x55,
        "kp 4" => 0x56,
        "kp 5" => 0x57,
        "kp 6" => 0x58,
        "kp 7" => 0x59,
        "kp 8" => 0x5B,
        "kp 9" => 0x5C,
        // Function & navigation keys
        "f5" => 0x60,
        "f6" => 0x61,
        "f7" => 0x62,
        "f3" => 0x63,
        "f8" => 0x64,
        "f9" => 0x65,
        "f11" => 0x67,
        "f13" => 0x69,
        "f16" => 0x6A,
        "f14" => 0x6B,
        "f10" => 0x6D,
        "f12" => 0x6F,
        "f15" => 0x71,
        "insert" => 0x72,
        "home" => 0x73,
        "page_up" | "page up" => 0x74,
        "delete" => 0x75,
        "f4" => 0x76,
        "end" => 0x77,
        "f2" => 0x78,
        "page_down" | "page down" => 0x79,
        "f1" => 0x7A,
        "left" => 0x7B,
        "right" => 0x7C,
        "down" => 0x7D,
        "up" => 0x7E,
        other => {
            if let Some(raw) = other.strip_prefix("vk")
                && let Ok(n) = raw.parse::<u32>()
            {
                return Some(n);
            }
            return None;
        }
    };
    Some(code)
}

/// Computes Carbon `RegisterEventHotKey` modifier bitmask (`cmd=0x100, shift=0x200, alt=0x800, ctrl=0x1000`, A06-17).
#[must_use]
pub fn macos_carbon_modifiers(modifiers: &BTreeSet<String>) -> u32 {
    let mut mask = 0u32;
    if modifiers.contains("cmd") {
        mask |= 0x0100;
    }
    if modifiers.contains("shift") {
        mask |= 0x0200;
    }
    if modifiers.contains("alt") {
        mask |= 0x0800;
    }
    if modifiers.contains("ctrl") {
        mask |= 0x1000;
    }
    mask
}

// ---------------------------------------------------------------------------
// Linux Global Hotkey Backend (Hyprland / X11 / Wayland Portal / Focused-Only)
// ---------------------------------------------------------------------------

/// Active Linux hotkey strategy chosen for the current desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxHotkeyMode {
    /// Hyprland compositor binds via `hyprctl keyword bind` + D-Bus trigger dispatch (A06-24).
    Hyprland,
    /// X11 session backend supporting passive grabs and mouse side buttons (A06-19/20).
    X11,
    /// Wayland session with `org.freedesktop.portal.GlobalShortcuts` available.
    WaylandPortal,
    /// Wayland session without compositor/portal global shortcuts; focused-window matcher only (A06-23).
    WaylandFocusedOnly,
    /// Headless session with no display server.
    Unavailable,
}

#[derive(Debug, Clone)]
struct HyprlandRegisteredBind {
    mods: String,
    key: String,
    has_release_bind: bool,
}

struct LinuxHotkeyState {
    installed: bool,
    listener_attached: bool,
    callback: Option<HotkeyCallback>,
    matcher: HotkeyMatcher,
    registrations: HashMap<String, HotkeyRegistration>,
    hyprland_binds: HashMap<String, HyprlandRegisteredBind>,
    mode: LinuxHotkeyMode,
}

/// Cross-session Linux [`HotkeyBackend`] supporting Hyprland (`hyprctl`), X11, XDG Desktop
/// Portal GlobalShortcuts, and focused-window Wayland degradation while keeping all parser,
/// conflict, hold, double-tap, and debounce logic shared via [`HotkeyMatcher`].
pub struct LinuxHotkeyBackend<R: CommandRunner> {
    runner: R,
    inner: Mutex<LinuxHotkeyState>,
}

impl LinuxHotkeyBackend<SystemCommandRunner> {
    /// Creates a production Linux hotkey backend using the host OS runner.
    #[must_use]
    pub fn system() -> Self {
        Self::new(SystemCommandRunner::new())
    }
}

impl<R: CommandRunner> LinuxHotkeyBackend<R> {
    /// Creates a Linux hotkey backend backed by an injectable [`CommandRunner`].
    ///
    /// By default no OS-level X11/Portal/D-Bus event loop is attached, so global hotkey
    /// installation honestly reports [`PlatformError::Unavailable`] while focused-window
    /// dispatch via [`Self::feed_raw_event`] remains usable. Call
    /// [`Self::with_external_listener`] when a live compositor/X11/D-Bus listener is wired.
    #[must_use]
    pub fn new(runner: R) -> Self {
        let mode = Self::probe_mode(&runner);
        Self {
            runner,
            inner: Mutex::new(LinuxHotkeyState {
                installed: false,
                listener_attached: false,
                callback: None,
                matcher: HotkeyMatcher::new(Vocabulary::Pynput),
                registrations: HashMap::new(),
                hyprland_binds: HashMap::new(),
                mode,
            }),
        }
    }

    /// Marks this backend as wired to an active OS-level X11/Portal/D-Bus event listener.
    #[must_use]
    pub fn with_external_listener(self) -> Self {
        self.set_listener_attached(true);
        self
    }

    /// Updates whether an active OS-level event listener is pumping events into this backend.
    pub fn set_listener_attached(&self, attached: bool) {
        self.inner
            .lock()
            .expect("lock linux hotkey state")
            .listener_attached = attached;
    }

    /// Returns whether an active OS-level event listener is attached.
    #[must_use]
    pub fn is_listener_attached(&self) -> bool {
        self.inner
            .lock()
            .expect("lock linux hotkey state")
            .listener_attached
    }

    /// Exposes the underlying runner (useful for test assertions).
    #[must_use]
    pub fn runner(&self) -> &R {
        &self.runner
    }

    /// Returns the detected Linux hotkey mode.
    #[must_use]
    pub fn mode(&self) -> LinuxHotkeyMode {
        self.inner.lock().expect("lock linux hotkey state").mode
    }

    /// Returns user-facing backend availability metadata matching A06-61.
    #[must_use]
    pub fn backend_status(&self) -> HotkeyBackendStatus {
        let (mode, attached) = {
            let guard = self.inner.lock().expect("lock linux hotkey state");
            (guard.mode, guard.listener_attached)
        };
        match (mode, attached) {
            (LinuxHotkeyMode::Hyprland, true) => HotkeyBackendStatus {
                available: true,
                backend_name: "hyprland".to_owned(),
                error: String::new(),
            },
            (LinuxHotkeyMode::Hyprland, false) => HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "Hyprland global hotkey D-Bus receiver (org.openwhisper.OpenWhisper) is not active; continuing with focused-window shortcuts.".to_owned(),
            },
            (LinuxHotkeyMode::X11, true) => HotkeyBackendStatus {
                available: true,
                backend_name: "x11".to_owned(),
                error: String::new(),
            },
            (LinuxHotkeyMode::X11, false) => HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "X11 global hotkey event loop is not active in this build; continuing with focused-window shortcuts.".to_owned(),
            },
            (LinuxHotkeyMode::WaylandPortal, true) => HotkeyBackendStatus {
                available: true,
                backend_name: "wayland_portal".to_owned(),
                error: String::new(),
            },
            (LinuxHotkeyMode::WaylandPortal, false) => HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "XDG GlobalShortcuts portal listener is not active in this build; continuing with focused-window shortcuts.".to_owned(),
            },
            (LinuxHotkeyMode::WaylandFocusedOnly, _) => HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "Wayland uses focused-window shortcuts; global X11 hooks are disabled."
                    .to_owned(),
            },
            (LinuxHotkeyMode::Unavailable, _) => HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "Global hotkeys unavailable; continuing with in-window controls.".to_owned(),
            },
        }
    }

    fn probe_mode(runner: &R) -> LinuxHotkeyMode {
        match detect_linux_session(runner) {
            LinuxSessionKind::Hyprland => {
                if runner.which("hyprctl") {
                    LinuxHotkeyMode::Hyprland
                } else {
                    LinuxHotkeyMode::WaylandFocusedOnly
                }
            }
            LinuxSessionKind::X11 => LinuxHotkeyMode::X11,
            LinuxSessionKind::Wayland => {
                if runner.which("gdbus")
                    && let Ok(out) = runner.run(
                        "gdbus",
                        &[
                            "introspect",
                            "--session",
                            "--dest",
                            "org.freedesktop.portal.Desktop",
                            "--object-path",
                            "/org/freedesktop/portal/desktop",
                        ],
                        None,
                    )
                    && out.success()
                    && out
                        .stdout_lossy()
                        .contains("org.freedesktop.portal.GlobalShortcuts")
                {
                    return LinuxHotkeyMode::WaylandPortal;
                }
                LinuxHotkeyMode::WaylandFocusedOnly
            }
            LinuxSessionKind::Headless => LinuxHotkeyMode::Unavailable,
        }
    }

    fn apply_hyprland_bind(
        &self,
        reg: &HotkeyRegistration,
    ) -> PlatformResult<HyprlandRegisteredBind> {
        let (mods, key) = format_hyprland_bind(&reg.hotkey)?;
        let parsed = parse_hotkey(
            &normalize_hotkey(&reg.hotkey, Vocabulary::Pynput),
            Vocabulary::Pynput,
        );
        let modmask = hyprland_modmask(&parsed.modifiers);

        // Per A06-24: never take a key Hyprland already binds.
        if let Ok(existing) = self.runner.run("hyprctl", &["binds", "-j"], None)
            && existing.success()
            && hyprland_bind_already_owned(&existing.stdout_lossy(), modmask, &key)
        {
            return Err(PlatformError::Hotkey(format!(
                "{} is already used by Hyprland",
                reg.hotkey
            )));
        }

        let trigger_cmd = format!(
            "gdbus call --session --dest org.openwhisper.OpenWhisper --object-path /org/openwhisper/OpenWhisper --method org.openwhisper.Control.Trigger {} false",
            reg.action
        );
        let press_spec = format!("{mods}, {key}, exec, {trigger_cmd}");
        let out = self
            .runner
            .run("hyprctl", &["keyword", "bind", &press_spec], None)
            .map_err(|err| err.into_platform_error("hyprctl bind"))?;
        if !out.success() {
            return Err(PlatformError::Hotkey(format!(
                "hyprctl bind failed: {}",
                out.stderr_lossy().trim()
            )));
        }

        let has_release_bind = reg.trigger_mode == TriggerMode::Hold;
        if has_release_bind {
            let rel_cmd = format!(
                "gdbus call --session --dest org.openwhisper.OpenWhisper --object-path /org/openwhisper/OpenWhisper --method org.openwhisper.Control.Trigger {} true",
                reg.action
            );
            let rel_spec = format!("{mods}, {key}, exec, {rel_cmd}");
            let rel_out = self
                .runner
                .run("hyprctl", &["keyword", "bindr", &rel_spec], None)
                .map_err(|err| err.into_platform_error("hyprctl bindr"))?;
            if !rel_out.success() {
                // Roll back press bind if release bind registration fails.
                let unbind_spec = format!("{mods}, {key}");
                let _ = self
                    .runner
                    .run("hyprctl", &["keyword", "unbind", &unbind_spec], None);
                return Err(PlatformError::Hotkey(format!(
                    "hyprctl bindr failed: {}",
                    rel_out.stderr_lossy().trim()
                )));
            }
        }

        Ok(HyprlandRegisteredBind {
            mods,
            key,
            has_release_bind,
        })
    }

    fn remove_hyprland_bind(&self, bind: &HyprlandRegisteredBind) {
        let spec = format!("{}, {}", bind.mods, bind.key);
        let _ = self
            .runner
            .run("hyprctl", &["keyword", "unbind", &spec], None);
        if bind.has_release_bind {
            let _ = self
                .runner
                .run("hyprctl", &["keyword", "unbind", &spec], None);
        }
    }

    /// Feeds a raw keyboard or mouse event (from X11 listener or focused-window fallback) through
    /// the shared [`HotkeyMatcher`] and forwards matched events to the installed callback.
    pub fn feed_raw_event(&self, event: RawInputEvent) -> MatchDecision {
        let (decision, callback) = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            let decision = guard.matcher.process(event);
            (decision, guard.callback.clone())
        };
        if let Some(cb) = callback {
            for ev in &decision.events {
                cb(ev.clone());
            }
        }
        decision
    }

    /// Dispatches a compositor/D-Bus/portal action trigger (e.g. Hyprland `Trigger(action, released)`).
    pub fn trigger_action(
        &self,
        action: &str,
        released: bool,
        timestamp_secs: f64,
    ) -> Vec<HotkeyEvent> {
        let (events, callback) = {
            let guard = self.inner.lock().expect("lock linux hotkey state");
            let enabled = guard.matcher.is_enabled();
            if !enabled && !released && action != "enable_disable" {
                return Vec::new();
            }
            let matching: Vec<&HotkeyRegistration> = guard
                .registrations
                .values()
                .filter(|r| r.action == action)
                .collect();
            let mut out = Vec::new();
            for reg in matching {
                let kind = match (reg.trigger_mode, released) {
                    (TriggerMode::Hold, false) => HotkeyEventKind::Pressed,
                    (TriggerMode::Hold, true) => HotkeyEventKind::Released,
                    (TriggerMode::Toggle, false) => HotkeyEventKind::Triggered,
                    (TriggerMode::DoubleTap, false) => HotkeyEventKind::DoubleTapped,
                    (_, true) => continue,
                };
                out.push(HotkeyEvent {
                    binding_id: reg.id.clone(),
                    action: reg.action.clone(),
                    kind,
                    timestamp_secs,
                });
            }
            (out, guard.callback.clone())
        };
        if let Some(cb) = callback {
            for ev in &events {
                cb(ev.clone());
            }
        }
        events
    }

    /// Parses a `gdbus monitor` / D-Bus signal line carrying `org.openwhisper.Control.Trigger`
    /// and dispatches it through [`Self::trigger_action`].
    pub fn handle_dbus_line(&self, line: &str, timestamp_secs: f64) -> Vec<HotkeyEvent> {
        if let Some((action, released)) = parse_dbus_trigger_line(line) {
            self.trigger_action(&action, released, timestamp_secs)
        } else {
            Vec::new()
        }
    }

    /// Probes whether `org.freedesktop.portal.GlobalShortcuts` is exported on the session D-Bus
    /// via `gdbus introspect`, gracefully returning `false` in headless CI or when unavailable.
    #[must_use]
    pub fn probe_portal_global_shortcuts(&self) -> bool {
        if !self.runner.which("gdbus") {
            return false;
        }
        self.runner
            .run(
                "gdbus",
                &[
                    "introspect",
                    "--session",
                    "--dest",
                    LINUX_DBUS_PORTAL_DEST,
                    "--object-path",
                    LINUX_DBUS_PORTAL_PATH,
                ],
                None,
            )
            .ok()
            .filter(|out| out.success())
            .is_some_and(|out| out.stdout_lossy().contains("GlobalShortcuts"))
    }
}

/// D-Bus service name used by Hyprland/Linux compositor hotkey dispatchers.
pub const LINUX_DBUS_CONTROL_SERVICE: &str = "org.openwhisper.Control";

/// D-Bus object path for [`LINUX_DBUS_CONTROL_SERVICE`].
pub const LINUX_DBUS_CONTROL_PATH: &str = "/org/openwhisper/Control";

/// `xdg-desktop-portal` D-Bus destination for Wayland GlobalShortcuts.
pub const LINUX_DBUS_PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";

/// `xdg-desktop-portal` D-Bus object path.
pub const LINUX_DBUS_PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// Parses a `gdbus monitor` / `dbus-monitor` line for `org.openwhisper.Control.Trigger`
/// (`('record_toggle', false)` or `("record_toggle", true)`), returning `(action, released)`.
#[must_use]
pub fn parse_dbus_trigger_line(line: &str) -> Option<(String, bool)> {
    if !line.contains("Trigger") {
        return None;
    }
    let open = line.find('(')?;
    let close = line[open + 1..].find(')')?;
    let inner = &line[open + 1..open + 1 + close];
    let (raw_action, raw_released) = inner.split_once(',')?;
    let action = raw_action
        .trim()
        .trim_matches(|c| c == '\'' || c == '"')
        .trim();
    if action.is_empty() {
        return None;
    }
    let released = match raw_released.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => true,
        "false" | "0" => false,
        _ => return None,
    };
    Some((action.to_owned(), released))
}

impl<R: CommandRunner> Drop for LinuxHotkeyBackend<R> {
    fn drop(&mut self) {
        let _ = self.uninstall();
    }
}

impl<R: CommandRunner> HotkeyBackend for LinuxHotkeyBackend<R> {
    fn install(&self, callback: HotkeyCallback) -> PlatformResult<()> {
        let mode = Self::probe_mode(&self.runner);
        let attached = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            guard.mode = mode;
            guard.listener_attached
        };

        if matches!(
            mode,
            LinuxHotkeyMode::Hyprland | LinuxHotkeyMode::X11 | LinuxHotkeyMode::WaylandPortal
        ) && !attached
        {
            // Keep callback stored so focused-window fallback (`feed_raw_event`) remains usable,
            // but never claim global hooks are active or install orphaned Hyprland keybinds when
            // no OS event loop / D-Bus receiver is running.
            let status = self.backend_status();
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            guard.callback = Some(callback);
            guard.installed = false;
            return Err(PlatformError::Unavailable(status.error));
        }

        match mode {
            LinuxHotkeyMode::WaylandFocusedOnly => {
                // Keep callback stored so focused-window fallback (`feed_raw_event`) works even
                // though global hooks are unavailable (A06-23).
                let mut guard = self.inner.lock().expect("lock linux hotkey state");
                guard.callback = Some(callback);
                guard.installed = false;
                Err(PlatformError::Unavailable(
                    "Wayland uses focused-window shortcuts; global X11 hooks are disabled."
                        .to_owned(),
                ))
            }
            LinuxHotkeyMode::Unavailable => Err(PlatformError::Unavailable(
                "Global hotkeys unavailable; continuing with in-window controls.".to_owned(),
            )),
            LinuxHotkeyMode::Hyprland => {
                let existing_regs: Vec<HotkeyRegistration> = {
                    let guard = self.inner.lock().expect("lock linux hotkey state");
                    guard.registrations.values().cloned().collect()
                };
                let mut applied = HashMap::new();
                for reg in existing_regs {
                    if let Ok(bind) = self.apply_hyprland_bind(&reg) {
                        applied.insert(reg.id, bind);
                    }
                }
                let mut guard = self.inner.lock().expect("lock linux hotkey state");
                guard.callback = Some(callback);
                guard.hyprland_binds = applied;
                guard.installed = true;
                Ok(())
            }
            LinuxHotkeyMode::X11 | LinuxHotkeyMode::WaylandPortal => {
                let mut guard = self.inner.lock().expect("lock linux hotkey state");
                guard.callback = Some(callback);
                guard.installed = true;
                Ok(())
            }
        }
    }

    fn uninstall(&self) -> PlatformResult<()> {
        let binds_to_remove: Vec<HyprlandRegisteredBind> = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            guard.installed = false;
            guard.callback = None;
            guard.hyprland_binds.drain().map(|(_, b)| b).collect()
        };
        for bind in binds_to_remove {
            self.remove_hyprland_bind(&bind);
        }
        Ok(())
    }

    fn is_installed(&self) -> bool {
        self.inner
            .lock()
            .expect("lock linux hotkey state")
            .installed
    }

    fn register_binding(&self, binding: HotkeyRegistration) -> PlatformResult<()> {
        let (mode, installed) = {
            let guard = self.inner.lock().expect("lock linux hotkey state");
            (guard.mode, guard.installed)
        };

        let normalized = normalize_hotkey(&binding.hotkey, Vocabulary::Pynput);
        let parsed = parse_hotkey(&normalized, Vocabulary::Pynput);
        if parsed.is_empty() {
            return Err(PlatformError::InvalidInput(format!(
                "hotkey '{}' for '{}' has no main key",
                binding.hotkey, binding.id
            )));
        }
        if parsed.is_mouse() && mode != LinuxHotkeyMode::X11 {
            return Err(PlatformError::Hotkey(format!(
                "Unsupported shortcut: {}",
                binding.hotkey
            )));
        }
        if mode == LinuxHotkeyMode::X11
            && !parsed.is_mouse()
            && let Some(main_key) = parsed.main_key.as_deref()
            && x11_keysym_for(main_key).is_none()
        {
            return Err(PlatformError::Hotkey(format!(
                "No key on this keyboard for shortcut {}",
                binding.hotkey
            )));
        }

        let maybe_hypr_bind = if mode == LinuxHotkeyMode::Hyprland && installed {
            Some(self.apply_hyprland_bind(&binding)?)
        } else if mode == LinuxHotkeyMode::Hyprland {
            // Validate Hyprland syntax even before `install()`.
            let _ = format_hyprland_bind(&binding.hotkey)?;
            None
        } else {
            None
        };

        let old_bind = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            guard.matcher.register(binding.clone())?;
            guard
                .registrations
                .insert(binding.id.clone(), binding.clone());
            if let Some(new_bind) = maybe_hypr_bind {
                guard.hyprland_binds.insert(binding.id.clone(), new_bind)
            } else {
                None
            }
        };
        if let Some(prev) = old_bind {
            self.remove_hyprland_bind(&prev);
        }
        Ok(())
    }

    fn unregister_binding(&self, id: &str) -> PlatformResult<bool> {
        let (removed, old_bind) = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            let removed = guard.matcher.unregister(id);
            guard.registrations.remove(id);
            let old_bind = guard.hyprland_binds.remove(id);
            (removed, old_bind)
        };
        if let Some(bind) = old_bind {
            self.remove_hyprland_bind(&bind);
        }
        Ok(removed)
    }

    fn clear_bindings(&self) -> PlatformResult<()> {
        let old_binds: Vec<HyprlandRegisteredBind> = {
            let mut guard = self.inner.lock().expect("lock linux hotkey state");
            guard.matcher.clear();
            guard.registrations.clear();
            guard.hyprland_binds.drain().map(|(_, b)| b).collect()
        };
        for bind in old_binds {
            self.remove_hyprland_bind(&bind);
        }
        Ok(())
    }

    fn set_enabled(&self, enabled: bool) {
        self.inner
            .lock()
            .expect("lock linux hotkey state")
            .matcher
            .set_enabled(enabled);
    }

    fn is_enabled(&self) -> bool {
        self.inner
            .lock()
            .expect("lock linux hotkey state")
            .matcher
            .is_enabled()
    }

    fn supports_mouse_buttons(&self) -> bool {
        // A06-62: on Linux, mouse side-button shortcuts are supported only on X11.
        self.mode() == LinuxHotkeyMode::X11
    }
}

// ---------------------------------------------------------------------------
// macOS Global Hotkey Backend (Carbon)
// ---------------------------------------------------------------------------

mod macos;
#[cfg(target_os = "macos")]
mod macos_carbon;
#[cfg(any(target_os = "macos", test))]
mod macos_clicks;

pub use macos::{
    MACOS_ACCESSIBILITY_TRUST_JXA, MacOsCarbonBinding, MacOsHotkeyBackend, NativeHotkeyCallback,
    NativeHotkeys,
};

/// Creates the default OS hotkey backend.
#[must_use]
pub fn default_hotkey_backend() -> Box<dyn HotkeyBackend> {
    #[cfg(windows)]
    {
        Box::new(WindowsHotkeyBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsHotkeyBackend::system())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxHotkeyBackend::system())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Box::new(StubHotkeyBackend::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_key(
        vk: u32,
        scan: u32,
        extended: bool,
        pressed: bool,
        timestamp_secs: f64,
    ) -> RawInputEvent {
        RawInputEvent::Key {
            key: win32_hook_key_name(vk, scan, extended).unwrap(),
            pressed,
            timestamp_secs,
            injected: false,
            extra_info: 0,
        }
    }

    #[test]
    fn windows_keypad_hold_survives_num_lock_changes_on_both_edges() {
        // Physical scan, VK with Num Lock off, VK with Num Lock on. Matches
        // the keypad pairs in the Python keyboard backend's keypad_keys.
        for (scan, off, on) in [
            (82, 45, 96),
            (79, 35, 97),
            (80, 40, 98),
            (81, 34, 99),
            (75, 37, 100),
            (76, 12, 101),
            (77, 39, 102),
            (71, 36, 103),
            (72, 38, 104),
            (73, 33, 105),
            (83, 46, 110),
        ] {
            let physical = win32_vk_to_key_name(on).unwrap();
            let mut m = HotkeyMatcher::new(Vocabulary::Windows);
            m.register(HotkeyRegistration {
                id: "record_toggle".into(),
                action: "record_toggle".into(),
                hotkey: physical.replace("kp ", "Num "),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
            assert_eq!(m.keypad_reservation("record_toggle"), None);
            for (down, up) in [(off, off), (off, on), (on, off)] {
                let press = m.process(windows_key(down, scan, false, true, 1.));
                assert!(press.swallow, "{physical}");
                assert_eq!(press.events[0].kind, HotkeyEventKind::Pressed);
                let repeat = m.process(windows_key(up, scan, false, true, 1.1));
                assert!(repeat.swallow && repeat.events.is_empty());
                let release = m.process(windows_key(up, scan, false, false, 1.2));
                assert!(release.swallow);
                assert_eq!(release.events[0].kind, HotkeyEventKind::Released);
                assert_eq!(release.events[0].binding_id, press.events[0].binding_id);
            }
            // No scan code or a dedicated extended key must never claim the keypad binding.
            assert_eq!(
                win32_hook_key_name(off, scan, true),
                win32_vk_to_key_name(off)
            );
            assert_eq!(
                win32_hook_key_name(off, 0, false),
                win32_vk_to_key_name(off)
            );
        }
    }

    #[test]
    fn windows_keypad_navigation_and_dedicated_arrows_do_not_steal_each_others_release() {
        let mut m = HotkeyMatcher::new(Vocabulary::Windows);
        for (action, hotkey) in [("keypad", "kp up"), ("arrow", "ArrowUp")] {
            m.register(HotkeyRegistration {
                id: action.into(),
                action: action.into(),
                hotkey: hotkey.into(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
        }
        for (extended, pressed, at, expected) in [
            (false, true, 0., "keypad"),
            (true, true, 0.1, "arrow"),
            (false, false, 0.2, "keypad"),
            (true, false, 0.3, "arrow"),
        ] {
            let decision = m.process(windows_key(0x26, 0x48, extended, pressed, at));
            assert!(decision.swallow);
            assert_eq!(decision.events[0].action, expected);
        }
        assert_eq!(
            win32_hook_key_name(0x0D, 0x1C, true).as_deref(),
            Some("kp enter")
        );
        assert_eq!(
            win32_hook_key_name(0x0D, 0x1C, false).as_deref(),
            Some("enter")
        );
    }

    #[test]
    fn windows_keypad_aliases_reserve_only_distinct_virtual_keys() {
        for (hotkey, scan, off, on) in [
            ("kp_up", 0x48, 0x26, 0x68),
            ("Num 8", 0x48, 0x26, 0x68),
            ("kp delete", 0x53, 0x2E, 0x6E),
            ("Num .", 0x53, 0x2E, 0x6E),
        ] {
            let mut m = HotkeyMatcher::new(Vocabulary::Windows);
            m.register(HotkeyRegistration {
                id: "cancel".into(),
                action: "cancel".into(),
                hotkey: format!("Ctrl+{hotkey}"),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .unwrap();
            assert_eq!(m.keypad_reservation("cancel"), Some((2, on)));
            assert!(m.reserved_keypad("cancel", (2, off), 0.).is_none());
            m.sync_windows_modifiers(|vk| vk == 0x11);
            assert!(!m.process(windows_key(off, scan, true, true, 1.)).swallow);
            assert!(!m.process(windows_key(off, scan, true, false, 1.1)).swallow);
            let press = m.process(windows_key(off, scan, false, true, 2.));
            assert_eq!(press.events[0].action, "cancel");
            assert!(m.reserved_keypad("cancel", (2, on), 2.01).is_none());
            assert!(m.process(windows_key(off, scan, false, false, 2.2)).swallow);
            assert_eq!(
                m.reserved_keypad("cancel", (2, on), 3.).unwrap().action,
                "cancel"
            );
        }
    }

    #[test]
    fn keypad_reservation_and_hook_share_debounce_and_respect_capture() {
        let mut m = HotkeyMatcher::new(Vocabulary::Windows);
        m.register(HotkeyRegistration {
            id: "record_toggle".into(),
            action: "record_toggle".into(),
            hotkey: "kp *".into(),
            trigger_mode: TriggerMode::Toggle,
            suppress: true,
        })
        .unwrap();
        let combo = (0, 0x6a);
        assert_eq!(m.keypad_reservation("record_toggle"), Some(combo));
        assert_eq!(
            m.reserved_keypad("record_toggle", combo, 0.)
                .unwrap()
                .action,
            "record_toggle"
        );
        assert!(m.reserved_keypad("record_toggle", combo, 0.1).is_none());
        assert!(m.reserved_keypad("record_toggle", (2, 0x6a), 1.).is_none());
        let event = RawInputEvent::Key {
            key: "kp *".into(),
            pressed: true,
            timestamp_secs: 2.,
            injected: false,
            extra_info: 0,
        };
        assert_eq!(m.process(event).events.len(), 1);
        assert!(m.reserved_keypad("record_toggle", combo, 2.8).is_none());
        m.set_enabled(false);
        assert!(m.keypad_reservation("record_toggle").is_none());
        m.set_enabled(true);
        m.capture_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(15));
        assert!(m.keypad_reservation("record_toggle").is_none());
        m.capture_until = None;
        m.clear();
        assert!(m.keypad_reservation("record_toggle").is_none());
    }

    #[test]
    fn windows_cancel_has_its_own_reservation_and_debouncer() {
        let mut m = HotkeyMatcher::new(Vocabulary::Windows);
        for (action, hotkey) in [("record_toggle", "kp *"), ("cancel", "Num -")] {
            m.register(HotkeyRegistration {
                id: action.into(),
                action: action.into(),
                hotkey: hotkey.into(),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .unwrap();
        }
        let minus = (0, 0x6d);
        assert_eq!(m.keypad_reservation("cancel"), Some(minus));
        assert_eq!(
            m.reserved_keypad("record_toggle", (0, 0x6a), 0.)
                .unwrap()
                .action,
            "record_toggle"
        );
        assert_eq!(
            m.reserved_keypad("cancel", minus, 0.04).unwrap().action,
            "cancel"
        );
        assert!(m.reserved_keypad("cancel", minus, 0.1).is_none());
        assert!(m.reserved_keypad("record_toggle", minus, 1.).is_none());
        assert!(m.reserved_keypad("cancel", (0, 0xbd), 1.).is_none());
        let press = m.process(RawInputEvent::Key {
            key: win32_vk_to_key_name(minus.1).unwrap(),
            pressed: true,
            timestamp_secs: 2.,
            injected: false,
            extra_info: 0,
        });
        assert!(press.swallow);
        assert_eq!(press.events[0].action, "cancel");
        assert!(m.reserved_keypad("cancel", minus, 2.01).is_none());
        m.set_enabled(false);
        assert!(m.keypad_reservation("cancel").is_none());
        m.set_enabled(true);
        m.capture_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
        assert!(m.keypad_reservation("cancel").is_none());
        m.capture_until = None;
        m.unregister("cancel");
        assert!(m.reserved_keypad("cancel", minus, 4.).is_none());
    }

    #[test]
    fn windows_multiply_recovers_after_dropped_releases_and_rejects_repeats() {
        let mut m = HotkeyMatcher::new(Vocabulary::Windows);
        m.register(HotkeyRegistration {
            id: "record_toggle".into(),
            action: "record_toggle".into(),
            hotkey: "Num *".into(),
            trigger_mode: TriggerMode::Toggle,
            suppress: true,
        })
        .unwrap();
        let key = |vk, pressed, timestamp_secs| RawInputEvent::Key {
            key: win32_vk_to_key_name(vk).unwrap(),
            pressed,
            timestamp_secs,
            injected: false,
            extra_info: 0,
        };
        assert_eq!(m.process(key(0x6a, true, 0.)).events.len(), 1);
        assert!(m.process(key(0x6a, true, 0.9)).events.is_empty());
        assert_eq!(m.process(key(0x6a, true, 4.)).events.len(), 1);
        m.process(key(0x41, true, 4.2));
        assert_eq!(m.process(key(0x6a, true, 4.5)).events.len(), 1);
        m.process(key(0x6a, false, 4.6));
        m.process(key(0x11, true, 5.0));
        m.sync_windows_modifiers(|v| v == 0x11);
        assert!(!m.process(key(0x6a, true, 5.2)).swallow);
        m.process(key(0x6a, false, 5.3));
        m.sync_windows_modifiers(|_| false);
        assert_eq!(m.process(key(0x6a, true, 5.8)).events.len(), 1);
        assert!(!m.keyboard_hold_active(6.));
        m.process(key(0x6a, false, 6.1));
        m.register(HotkeyRegistration {
            id: "record_toggle".into(),
            action: "record_toggle".into(),
            hotkey: "kp *".into(),
            trigger_mode: TriggerMode::Hold,
            suppress: true,
        })
        .unwrap();
        m.process(key(0x6a, true, 6.5));
        assert!(m.keyboard_hold_active(7.));
        assert!(!m.keyboard_hold_active(10.));
    }

    #[test]
    fn parser_canonicalizer_and_display_formatting() {
        // Windows vocabulary
        assert_eq!(
            normalize_hotkey("Shift+Control+R", Vocabulary::Windows),
            "ctrl+shift+r"
        );
        assert_eq!(
            normalize_hotkey("Windows+Alt+kp_*", Vocabulary::Windows),
            "alt+win+kp *"
        );
        assert_eq!(
            format_hotkey_display("ctrl+alt+kp *", Vocabulary::Windows, false),
            "Ctrl+Alt+*"
        );
        assert_eq!(
            format_hotkey_display("ctrl+mouse4", Vocabulary::Windows, false),
            "Ctrl+Mouse 4"
        );

        // Pynput vocabulary (macOS / Linux)
        assert_eq!(
            normalize_hotkey("Option+Super+Return", Vocabulary::Pynput),
            "cmd+alt+enter"
        );
        assert_eq!(
            format_hotkey_display("cmd+alt+enter", Vocabulary::Pynput, true),
            "⌘⌥↩"
        );
        assert_eq!(
            format_hotkey_display("cmd+ctrl+kp_5", Vocabulary::Pynput, false),
            "Super+Ctrl+Num 5"
        );

        // Mouse notes
        assert!(mouse_shortcut_note("mouse4", Vocabulary::Windows).contains("Back"));
        assert!(mouse_shortcut_note("mouse5", Vocabulary::Windows).contains("Forward"));
        assert!(mouse_shortcut_note("ctrl+r", Vocabulary::Windows).is_empty());
    }

    #[test]
    fn conflict_detector_matches_canonical_equivalents_and_respects_exclusions() {
        let existing = vec![
            ConflictBinding {
                kind: ConflictKind::Standard,
                id: "record_toggle".to_owned(),
                label: "Recording".to_owned(),
                hotkey: "kp *".to_owned(),
            },
            ConflictBinding {
                kind: ConflictKind::Profile,
                id: "prof-1".to_owned(),
                label: "Email Profile".to_owned(),
                hotkey: "ctrl+shift+e".to_owned(),
            },
            ConflictBinding {
                kind: ConflictKind::Action,
                id: "act-1".to_owned(),
                label: "Send to Slack".to_owned(),
                hotkey: "alt+mouse4".to_owned(),
            },
        ];

        // `kp_*` conflicts with `kp *`
        let c1 = detect_conflict("kp_*", &existing, None, Vocabulary::Windows)
            .expect("should detect kp_* conflict");
        assert_eq!(c1.id, "record_toggle");
        assert_eq!(c1.label, "Recording");

        // Self-exclusion ignores the binding being edited
        assert!(
            detect_conflict(
                "kp_*",
                &existing,
                Some((ConflictKind::Standard, "record_toggle")),
                Vocabulary::Windows
            )
            .is_none()
        );

        // Modifier order and aliases still conflict
        let c2 = detect_conflict("Shift+Control+E", &existing, None, Vocabulary::Windows)
            .expect("should detect profile conflict");
        assert_eq!(c2.kind, ConflictKind::Profile);
        assert_eq!(c2.label, "Email Profile");

        // Mouse combo conflict
        let c3 = detect_conflict("Alt+Mouse4", &existing, None, Vocabulary::Windows)
            .expect("should detect mouse conflict");
        assert_eq!(c3.kind, ConflictKind::Action);

        // Unbound / distinct combo has no conflict
        assert!(detect_conflict("", &existing, None, Vocabulary::Windows).is_none());
        assert!(detect_conflict("ctrl+alt+z", &existing, None, Vocabulary::Windows).is_none());
    }

    #[test]
    fn fake_hotkey_backend_matches_combos_mouse_buttons_synthetic_tags_and_enable_disable() {
        let backend = FakeHotkeyBackend::new(Vocabulary::Windows);
        let received = Arc::new(Mutex::new(Vec::<HotkeyEvent>::new()));
        let received_cb = Arc::clone(&received);

        backend
            .install(Arc::new(move |ev| {
                received_cb.lock().expect("lock received").push(ev);
            }))
            .unwrap();
        assert!(backend.is_installed());

        backend
            .register_binding(HotkeyRegistration {
                id: "rec".to_owned(),
                action: "record_toggle".to_owned(),
                hotkey: "ctrl+alt+r".to_owned(),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .unwrap();
        backend
            .register_binding(HotkeyRegistration {
                id: "push".to_owned(),
                action: "push_to_talk".to_owned(),
                hotkey: "mouse4".to_owned(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
        backend
            .register_binding(HotkeyRegistration {
                id: "toggle_all".to_owned(),
                action: "enable_disable".to_owned(),
                hotkey: "ctrl+alt+kp *".to_owned(),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .unwrap();

        // Press Ctrl+Alt+R -> triggers once, swallowed; repeat ignored.
        backend.inject_event(RawInputEvent::Key {
            key: "ctrl".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.0,
        });
        backend.inject_event(RawInputEvent::Key {
            key: "alt".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.01,
        });
        let d = backend.inject_event(RawInputEvent::Key {
            key: "r".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.02,
        });
        assert!(d.swallow);
        assert_eq!(d.events.len(), 1);
        assert_eq!(d.events[0].action, "record_toggle");
        assert_eq!(d.events[0].kind, HotkeyEventKind::Triggered);

        // Auto-repeat while held must not re-fire.
        let rep = backend.inject_event(RawInputEvent::Key {
            key: "r".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.05,
        });
        assert!(rep.events.is_empty());

        // Release keys
        for k in ["r", "alt", "ctrl"] {
            backend.inject_event(RawInputEvent::Key {
                key: k.into(),
                pressed: false,
                injected: false,
                extra_info: 0,
                timestamp_secs: 1.1,
            });
        }

        // Own synthetic input is passed through untouched.
        let syn = backend.inject_event(RawInputEvent::MouseButton {
            button: MouseButton::Mouse4,
            pressed: true,
            injected: true,
            extra_info: SYNTHETIC_INPUT_TAG,
            timestamp_secs: 1.5,
        });
        assert!(!syn.swallow);
        assert!(syn.events.is_empty());

        // Real Mouse4 hold press + release
        let m_down = backend.inject_event(RawInputEvent::MouseButton {
            button: MouseButton::Mouse4,
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.0,
        });
        assert!(m_down.swallow);
        assert_eq!(m_down.events[0].kind, HotkeyEventKind::Pressed);

        let m_up = backend.inject_event(RawInputEvent::MouseButton {
            button: MouseButton::Mouse4,
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.4,
        });
        assert!(m_up.swallow);
        assert_eq!(m_up.events[0].kind, HotkeyEventKind::Released);

        // When disabled, normal bindings do not fire, but `enable_disable` still does!
        backend.set_enabled(false);
        assert!(!backend.is_enabled());
        let ignored = backend.inject_event(RawInputEvent::MouseButton {
            button: MouseButton::Mouse4,
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 3.0,
        });
        assert!(ignored.events.is_empty());

        backend.inject_event(RawInputEvent::Key {
            key: "ctrl".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 3.1,
        });
        backend.inject_event(RawInputEvent::Key {
            key: "alt".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 3.11,
        });
        let enable_ev = backend.inject_event(RawInputEvent::Key {
            key: "kp *".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 3.12,
        });
        assert_eq!(enable_ev.events.len(), 1);
        assert_eq!(enable_ev.events[0].action, "enable_disable");

        assert_eq!(received.lock().expect("lock").len(), 4);
    }

    #[derive(Default)]
    struct FakeHoldHost {
        recording: bool,
        canceled: bool,
        latch_enabled: bool,
        accept_start: bool,
    }

    impl HoldHost for FakeHoldHost {
        fn is_recording(&self) -> bool {
            self.recording
        }
        fn capture_canceled(&self) -> bool {
            self.canceled
        }
        fn hands_free_latch(&self) -> bool {
            self.latch_enabled
        }
        fn wait_until_recording(&mut self, _timeout_secs: f64) -> bool {
            self.recording
        }
        fn perform(&mut self, output: &HoldOutput) -> bool {
            match output {
                HoldOutput::Start => {
                    if self.accept_start {
                        self.recording = true;
                        true
                    } else {
                        false
                    }
                }
                HoldOutput::Stop | HoldOutput::Cancel => {
                    self.recording = false;
                    true
                }
                _ => true,
            }
        }
    }

    #[test]
    fn hold_machine_handles_long_hold_short_cancel_and_double_tap_latch() {
        let mut host = FakeHoldHost {
            accept_start: true,
            latch_enabled: true,
            ..Default::default()
        };
        let mut machine = HoldMachine::default();

        // 1. Long hold (>= 250ms) starts on press and stops on release.
        let out = machine.press(&mut host, 10.0);
        assert_eq!(out, vec![HoldOutput::Start]);
        assert_eq!(machine.state(), HoldState::Holding);

        let out = machine.release(&mut host, 10.35);
        assert_eq!(out, vec![HoldOutput::Stop]);
        assert_eq!(machine.state(), HoldState::Idle);
        machine.recording_ended();

        // 2. Short tap (< 250ms) with latch enabled enters TapPending; second tap within 400ms latches!
        machine.press(&mut host, 20.0);
        let out = machine.release(&mut host, 20.1);
        assert_eq!(machine.state(), HoldState::TapPending);
        assert!(matches!(out[0], HoldOutput::ArmDeadline { .. }));

        let out = machine.press(&mut host, 20.25);
        assert_eq!(machine.state(), HoldState::Latched);
        assert_eq!(out, vec![HoldOutput::CancelDeadline, HoldOutput::Latch]);

        // Releasing the second press keeps recording latched.
        let out = machine.release(&mut host, 20.3);
        assert!(out.is_empty());
        assert_eq!(machine.state(), HoldState::Latched);

        // Next press unlatches and stops recording.
        let out = machine.press(&mut host, 25.0);
        assert_eq!(out, vec![HoldOutput::Unlatch, HoldOutput::Stop]);
        assert_eq!(machine.state(), HoldState::Idle);
        machine.recording_ended();

        // 3. Short tap whose deadline expires cancels recording.
        machine.press(&mut host, 30.0);
        machine.release(&mut host, 30.08);
        let generation = machine.generation();
        let out = machine.deadline(&mut host, generation);
        assert_eq!(out, vec![HoldOutput::Cancel]);
        assert_eq!(machine.state(), HoldState::Idle);
    }

    #[test]
    fn double_tap_detector_triggers_on_quick_taps_and_rejects_holds_or_interruptions() {
        let mut detector = DoubleTapDetector::new(250, 400);

        // First tap
        assert!(!detector.on_target_press(1.0));
        detector.on_target_release(1.08);
        // Second tap within 400ms -> fires!
        assert!(detector.on_target_press(1.25));
        detector.on_target_release(1.32);

        // Third tap immediately after does NOT double-fire.
        assert!(!detector.on_target_press(1.4));
        detector.on_target_release(1.45);

        // Intervening key cancels pending double-tap.
        detector.on_other_key();
        assert!(!detector.on_target_press(1.55));
        detector.on_target_release(1.60);

        // Gap > 400ms does not trigger.
        assert!(!detector.on_target_press(2.5));
        // Long hold (> 250ms) does not arm double-tap.
        detector.on_target_release(3.0);
        assert!(!detector.on_target_press(3.1));
    }

    #[test]
    fn matcher_handles_double_tap_debounce_and_early_modifier_release() {
        let mut matcher = HotkeyMatcher::new(Vocabulary::Windows);
        matcher.set_debounce_ms(200);
        matcher
            .register(HotkeyRegistration {
                id: "dt".into(),
                action: "scratchpad_toggle".into(),
                hotkey: "f9".into(),
                trigger_mode: TriggerMode::DoubleTap,
                suppress: false,
            })
            .unwrap();
        matcher
            .register(HotkeyRegistration {
                id: "hold_combo".into(),
                action: "record_toggle".into(),
                hotkey: "ctrl+space".into(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
        matcher
            .register(HotkeyRegistration {
                id: "tog".into(),
                action: "cancel".into(),
                hotkey: "kp -".into(),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .unwrap();

        // DoubleTap through matcher
        let d1 = matcher.process(RawInputEvent::Key {
            key: "f9".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.0,
        });
        assert!(d1.events.is_empty());
        matcher.process(RawInputEvent::Key {
            key: "f9".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.08,
        });
        let d2 = matcher.process(RawInputEvent::Key {
            key: "f9".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.22,
        });
        assert_eq!(d2.events.len(), 1);
        assert_eq!(d2.events[0].kind, HotkeyEventKind::DoubleTapped);
        matcher.process(RawInputEvent::Key {
            key: "f9".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 1.28,
        });

        // Hold combo where modifier (`ctrl`) is released BEFORE main key (`space`)
        matcher.process(RawInputEvent::Key {
            key: "ctrl".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.0,
        });
        let down = matcher.process(RawInputEvent::Key {
            key: "space".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.01,
        });
        assert_eq!(down.events[0].kind, HotkeyEventKind::Pressed);
        matcher.process(RawInputEvent::Key {
            key: "ctrl".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.3,
        });
        let up = matcher.process(RawInputEvent::Key {
            key: "space".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.35,
        });
        assert_eq!(up.events.len(), 1);
        assert_eq!(up.events[0].kind, HotkeyEventKind::Released);

        // Toggle debounce blocks second press within 200ms and allows after 200ms
        let t1 = matcher.process(RawInputEvent::Key {
            key: "kp -".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 5.0,
        });
        assert_eq!(t1.events.len(), 1);
        matcher.process(RawInputEvent::Key {
            key: "kp -".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 5.05,
        });
        let t2 = matcher.process(RawInputEvent::Key {
            key: "kp -".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 5.10,
        });
        assert!(t2.events.is_empty());
        matcher.process(RawInputEvent::Key {
            key: "kp -".into(),
            pressed: false,
            injected: false,
            extra_info: 0,
            timestamp_secs: 5.15,
        });
        let t3 = matcher.process(RawInputEvent::Key {
            key: "kp -".into(),
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 5.35,
        });
        assert_eq!(t3.events.len(), 1);

        // Pairwise conflict scan and default tables
        let defaults_win = default_hotkeys("windows");
        let defaults_mac = default_hotkeys("darwin");
        assert!(
            defaults_win
                .iter()
                .any(|(k, v)| *k == "record_toggle" && *v == "kp *")
        );
        assert!(
            defaults_mac
                .iter()
                .any(|(k, v)| *k == "record_toggle" && *v == "ctrl+alt+r")
        );
        let conflicts = find_all_conflicts(
            &[
                ConflictBinding {
                    kind: ConflictKind::Standard,
                    id: "a".into(),
                    label: "A".into(),
                    hotkey: "ctrl+alt+r".into(),
                },
                ConflictBinding {
                    kind: ConflictKind::Transform,
                    id: "b".into(),
                    label: "B".into(),
                    hotkey: "Alt+Control+R".into(),
                },
            ],
            Vocabulary::Windows,
        );
        assert_eq!(conflicts.len(), 1);
    }

    #[test]
    fn linux_hyprland_hotkey_backend_registers_checks_conflicts_unbinds_and_triggers() {
        use crate::command::MockCommandRunner;

        assert_eq!(
            format_hyprland_bind("ctrl+alt+kp *").unwrap(),
            ("CTRL ALT".to_owned(), "KP_Multiply".to_owned())
        );
        assert_eq!(
            format_hyprland_bind("super+shift+f12").unwrap(),
            ("SUPER SHIFT".to_owned(), "F12".to_owned())
        );
        assert!(format_hyprland_bind("mouse4").is_err());

        let mock = MockCommandRunner::new()
            .with_env("HYPRLAND_INSTANCE_SIGNATURE", "sig-hypr")
            .with_tool("hyprctl");
        // Without a live D-Bus control receiver, Hyprland reports unavailable and never installs orphaned binds.
        let unattached = LinuxHotkeyBackend::new(mock.clone());
        assert_eq!(unattached.mode(), LinuxHotkeyMode::Hyprland);
        assert!(!unattached.backend_status().available);
        assert!(unattached.backend_status().error.contains("D-Bus receiver"));
        assert!(matches!(
            unattached.install(Arc::new(|_| {})),
            Err(PlatformError::Unavailable(_))
        ));
        assert!(!unattached.is_installed());
        assert!(mock.recorded().is_empty());

        let backend = unattached.with_external_listener();
        assert_eq!(backend.mode(), LinuxHotkeyMode::Hyprland);
        assert!(backend.backend_status().available);
        assert_eq!(backend.backend_status().backend_name, "hyprland");
        assert!(!backend.supports_mouse_buttons());

        let received = Arc::new(Mutex::new(Vec::<HotkeyEvent>::new()));
        let rx_cb = Arc::clone(&received);
        backend
            .install(Arc::new(move |ev| rx_cb.lock().unwrap().push(ev)))
            .expect("install hyprland backend");
        assert!(backend.is_installed());

        // Refuses shortcut already bound by Hyprland (A06-24: modmask 4=CTRL, key="q").
        mock.push_ok(r#"[{"modmask":4,"key":"q","description":"Kill window","arg":""}]"#);
        let err = backend
            .register_binding(HotkeyRegistration {
                id: "conflict".into(),
                action: "cancel".into(),
                hotkey: "ctrl+q".into(),
                trigger_mode: TriggerMode::Toggle,
                suppress: true,
            })
            .expect_err("must refuse key already owned by Hyprland");
        assert!(err.to_string().contains("already used by Hyprland"));

        // Registers Hold binding with both `bind` (press) and `bindr` (release).
        mock.clear_recorded();
        mock.push_ok("[]"); // hyprctl binds -j
        mock.push_ok("ok"); // hyprctl keyword bind
        mock.push_ok("ok"); // hyprctl keyword bindr
        backend
            .register_binding(HotkeyRegistration {
                id: "rec".into(),
                action: "record_toggle".into(),
                hotkey: "ctrl+alt+kp *".into(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .expect("register hyprland hold bind");
        let calls = mock.recorded();
        assert_eq!(calls[1].args[0..2], ["keyword", "bind"]);
        assert!(calls[1].args[2].contains("CTRL ALT, KP_Multiply, exec"));
        assert_eq!(calls[2].args[0..2], ["keyword", "bindr"]);

        // Compositor trigger dispatches press and release events to callback.
        let down = backend.trigger_action("record_toggle", false, 1.0);
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].kind, HotkeyEventKind::Pressed);
        // Release still fires even if disabled mid-hold (A06-06).
        backend.set_enabled(false);
        let up = backend.trigger_action("record_toggle", true, 1.5);
        assert_eq!(up.len(), 1);
        assert_eq!(up[0].kind, HotkeyEventKind::Released);
        assert_eq!(received.lock().unwrap().len(), 2);

        // Uninstalling unbinds previously installed Hyprland binds cleanly.
        mock.clear_recorded();
        mock.push_ok("ok");
        mock.push_ok("ok");
        backend.uninstall().unwrap();
        assert!(!backend.is_installed());
        assert!(
            mock.recorded()
                .iter()
                .any(|c| c.args.len() >= 2 && c.args[1] == "unbind")
        );
    }

    #[test]
    fn linux_x11_wayland_portal_and_focused_only_modes_honor_a06_matrix() {
        use crate::command::MockCommandRunner;

        // 1. X11 detects mode and supports mouse buttons; reports unavailable until a live event loop is attached.
        assert_eq!(x11_keysym_for("kp *"), Some(0xFFAA));
        assert_eq!(x11_keysym_for("f12"), Some(0xFFC9));
        let x11_mock = MockCommandRunner::new().with_env("DISPLAY", ":0");
        let x11 = LinuxHotkeyBackend::new(x11_mock);
        assert_eq!(x11.mode(), LinuxHotkeyMode::X11);
        assert!(x11.supports_mouse_buttons());
        assert!(!x11.backend_status().available);
        assert!(matches!(
            x11.install(Arc::new(|_| {})),
            Err(PlatformError::Unavailable(_))
        ));
        assert!(!x11.is_installed());

        let x11 = x11.with_external_listener();
        assert!(x11.backend_status().available);
        let events = Arc::new(Mutex::new(Vec::<HotkeyEvent>::new()));
        let ev_cb = Arc::clone(&events);
        x11.install(Arc::new(move |e| ev_cb.lock().unwrap().push(e)))
            .unwrap();
        x11.register_binding(HotkeyRegistration {
            id: "m4".into(),
            action: "record_toggle".into(),
            hotkey: "mouse4".into(),
            trigger_mode: TriggerMode::Toggle,
            suppress: false,
        })
        .unwrap();
        x11.feed_raw_event(RawInputEvent::MouseButton {
            button: MouseButton::Mouse4,
            pressed: true,
            injected: false,
            extra_info: 0,
            timestamp_secs: 2.0,
        });
        assert_eq!(events.lock().unwrap().len(), 1);

        // 2. Wayland with GlobalShortcuts portal detects WaylandPortal and reports unavailable until portal listener is attached.
        let portal_mock = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_tool("gdbus");
        portal_mock.push_ok("interface org.freedesktop.portal.GlobalShortcuts {}");
        let portal = LinuxHotkeyBackend::new(portal_mock);
        assert_eq!(portal.mode(), LinuxHotkeyMode::WaylandPortal);
        assert!(!portal.supports_mouse_buttons());
        assert!(!portal.backend_status().available);
        assert!(matches!(
            portal.install(Arc::new(|_| {})),
            Err(PlatformError::Unavailable(_))
        ));
        assert!(!portal.is_installed());

        // 3. Generic Wayland without portal degrades cleanly with exact A06-23 message
        //    while keeping focused-window `feed_raw_event` matcher usable.
        let wl_mock = MockCommandRunner::new().with_env("WAYLAND_DISPLAY", "wayland-0");
        let wl = LinuxHotkeyBackend::new(wl_mock);
        assert_eq!(wl.mode(), LinuxHotkeyMode::WaylandFocusedOnly);
        assert!(!wl.backend_status().available);
        assert!(wl.backend_status().error.contains("focused-window"));
        let wl_events = Arc::new(Mutex::new(Vec::<HotkeyEvent>::new()));
        let wl_cb = Arc::clone(&wl_events);
        let err = wl
            .install(Arc::new(move |e| wl_cb.lock().unwrap().push(e)))
            .expect_err("generic wayland has no global hook");
        assert!(matches!(err, PlatformError::Unavailable(_)));
        wl.register_binding(HotkeyRegistration {
            id: "rec".into(),
            action: "record_toggle".into(),
            hotkey: "ctrl+alt+r".into(),
            trigger_mode: TriggerMode::Toggle,
            suppress: false,
        })
        .unwrap();
        // Mouse shortcut rejected on Wayland (A06-62).
        assert!(
            wl.register_binding(HotkeyRegistration {
                id: "m".into(),
                action: "cancel".into(),
                hotkey: "mouse5".into(),
                trigger_mode: TriggerMode::Toggle,
                suppress: false,
            })
            .is_err()
        );
        // Focused-window events still fire!
        for k in ["ctrl", "alt", "r"] {
            wl.feed_raw_event(RawInputEvent::Key {
                key: k.into(),
                pressed: true,
                injected: false,
                extra_info: 0,
                timestamp_secs: 3.0,
            });
        }
        assert_eq!(wl_events.lock().unwrap().len(), 1);
    }

    #[test]
    fn macos_keycodes_and_modifiers_match_carbon() {
        assert_eq!(macos_keycode_for("r"), Some(0x0F));
        assert_eq!(macos_keycode_for("esc"), Some(0x35));
        assert_eq!(macos_keycode_for("f12"), Some(0x6F));
        let mods = ["cmd", "ctrl", "alt", "shift"].map(str::to_owned);
        assert_eq!(macos_carbon_modifiers(&BTreeSet::from(mods)), 0x1B00);
    }

    #[test]
    #[ignore = "interactive"]
    fn windows_real_hotkey_hook_install_and_uninstall() {
        #[cfg(windows)]
        {
            let backend = WindowsHotkeyBackend::new();
            backend.install(Arc::new(|_| {})).expect("install hook");
            assert!(backend.is_installed());
            backend.uninstall().expect("uninstall hook");
            assert!(!backend.is_installed());
        }
    }

    #[test]
    #[ignore = "interactive"]
    fn linux_real_hotkey_status_probe_interactive() {
        let backend = LinuxHotkeyBackend::system();
        let _ = backend.backend_status();
    }
}
