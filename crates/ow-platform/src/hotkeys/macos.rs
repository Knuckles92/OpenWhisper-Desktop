//! macOS hotkey backend.
//!
//! macOS matches the shortcuts itself and reports only presses and releases of the ones that
//! were registered. Those go through the shared [`HotkeyMatcher`], so debouncing, holds,
//! double taps and pausing behave as on Windows.
//!
//! The set of registered shortcuts is not changed call by call. Each change schedules
//! [`Shared::reconcile`] on the main thread, which compares what should be registered with
//! what is. Settings may therefore change from any thread and in any order.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::{
    HotkeyBackend, HotkeyBackendStatus, HotkeyCallback, HotkeyEvent, HotkeyMatcher,
    HotkeyRegistration, RawInputEvent, TriggerMode, Vocabulary, is_mouse_key,
    macos_carbon_modifiers, macos_keycode_for, normalize_hotkey, parse_hotkey,
};
use crate::command::{CommandRunner, SystemCommandRunner};
use crate::error::{PlatformError, PlatformResult};

/// The shortcut editor frees all shortcuts for at most this long, in case it goes away
/// without saying so.
const CAPTURE_LIMIT: Duration = Duration::from_secs(15);

/// JXA script querying macOS Accessibility trust via `AXIsProcessTrusted()` (A06-54).
pub const MACOS_ACCESSIBILITY_TRUST_JXA: &str =
    "ObjC.import('ApplicationServices'); String($.AXIsProcessTrusted());";

/// Receives `(hotkey id, released)` on the main thread. Must not block.
pub type NativeHotkeyCallback = Arc<dyn Fn(u32, bool) + Send + Sync>;

/// The operating system calls that the backend needs, replaced by a fake in tests.
pub trait NativeHotkeys: Send + Sync {
    /// Passive AppKit observation is independent of registered Carbon shortcuts.
    fn observe_clicks(
        &self,
        _callback: std::sync::Weak<super::WalkthroughClick>,
    ) -> Result<super::WalkthroughObservation, &'static str> {
        Err(super::NO_CLICK_MONITOR)
    }
    /// Starts delivering events to `callback`. Must be called on the main thread.
    fn install(&self, callback: NativeHotkeyCallback) -> PlatformResult<()>;
    /// Runs `job` on the main thread, never before this call returns.
    fn run_on_main(&self, delay: Duration, job: Box<dyn FnOnce() + Send>);
    /// Registers a shortcut under `id`. Called on the main thread only.
    fn register(&self, id: u32, keycode: u32, modifiers: u32) -> PlatformResult<()>;
    /// Releases the shortcut registered under `id`. Called on the main thread only.
    fn unregister(&self, id: u32);
}

/// Compiled macOS Carbon hotkey registration descriptor (`RegisterEventHotKey` seam, A06-17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsCarbonBinding {
    pub id: String,
    pub action: String,
    pub keycode: u32,
    pub carbon_modifiers: u32,
    pub trigger_mode: TriggerMode,
    modifiers: BTreeSet<String>,
    main_key: String,
}

/// A key combination as the matcher spells it.
#[derive(Debug, Clone)]
struct Combo {
    modifiers: BTreeSet<String>,
    main_key: String,
}

/// A combination that macOS currently delivers to us.
struct Registered {
    keycode: u32,
    carbon_modifiers: u32,
    combo: Combo,
}

struct State {
    installed: bool,
    callback: Option<HotkeyCallback>,
    matcher: HotkeyMatcher,
    bindings: HashMap<String, MacOsCarbonBinding>,
    registered: HashMap<u32, Registered>,
    /// Registered ids whose key is down.
    held: HashSet<u32>,
    next_id: u32,
}

impl State {
    /// The combinations that should be registered now. Several bindings may share one.
    fn wanted(&self) -> BTreeMap<(u32, u32), Combo> {
        let capturing = self
            .matcher
            .capture_until
            .is_some_and(|until| Instant::now() < until);
        if !self.installed || capturing {
            return BTreeMap::new();
        }
        // While paused, other apps get the keys back. Only the shortcut that resumes stays.
        self.bindings
            .values()
            .filter(|b| self.matcher.is_enabled() || b.action == "enable_disable")
            .map(|b| {
                let combo = Combo {
                    modifiers: b.modifiers.clone(),
                    main_key: b.main_key.clone(),
                };
                ((b.keycode, b.carbon_modifiers), combo)
            })
            .collect()
    }

    /// Runs one press or release of `combo` through the matcher.
    fn process(&mut self, combo: &Combo, released: bool, now: f64) -> Vec<HotkeyEvent> {
        if released {
            self.matcher.pressed_modifiers.clear();
        } else {
            self.matcher.pressed_modifiers.clone_from(&combo.modifiers);
            // macOS reports one press per physical press, so this is never key repeat.
            self.matcher.pressed_keys.remove(&combo.main_key);
        }
        self.matcher
            .process(RawInputEvent::Key {
                key: combo.main_key.clone(),
                pressed: !released,
                injected: false,
                extra_info: 0,
                timestamp_secs: now,
            })
            .events
    }
}

struct Shared {
    native: Option<Arc<dyn NativeHotkeys>>,
    started: Instant,
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Handles a press or release that macOS matched to the registered hotkey `id`.
    fn on_native_event(&self, id: u32, released: bool, now: f64) {
        let (events, callback) = {
            let mut state = self.lock();
            // A late event of a shortcut that was released meanwhile.
            let Some(combo) = state.registered.get(&id).map(|r| r.combo.clone()) else {
                return;
            };
            if released {
                state.held.remove(&id);
            } else {
                state.held.insert(id);
            }
            (state.process(&combo, released, now), state.callback.clone())
        };
        send(callback, events);
    }

    /// Makes macOS deliver exactly the wanted shortcuts. Runs on the main thread.
    fn reconcile(&self) {
        let Some(native) = &self.native else {
            return;
        };
        let now = self.now();
        let (events, callback) = {
            let mut state = self.lock();
            let mut wanted = state.wanted();
            let mut stale = Vec::new();
            for (id, r) in &state.registered {
                if wanted.remove(&(r.keycode, r.carbon_modifiers)).is_none() {
                    stale.push(*id);
                }
            }
            let mut events = Vec::new();
            for id in stale {
                native.unregister(id);
                let gone = state.registered.remove(&id);
                // macOS will not report this release any more, and a held recording needs it.
                if state.held.remove(&id)
                    && let Some(gone) = gone
                {
                    events.extend(state.process(&gone.combo, true, now));
                }
            }
            for ((keycode, carbon_modifiers), combo) in wanted {
                let id = state.next_id;
                state.next_id = state.next_id.wrapping_add(1);
                match native.register(id, keycode, carbon_modifiers) {
                    Ok(()) => {
                        state.registered.insert(
                            id,
                            Registered {
                                keycode,
                                carbon_modifiers,
                                combo,
                            },
                        );
                    }
                    Err(err) => tracing::warn!(
                        key = %combo.main_key,
                        modifiers = ?combo.modifiers,
                        "Global hotkey not registered: {err}"
                    ),
                }
            }
            (events, state.callback.clone())
        };
        send(callback, events);
    }
}

fn send(callback: Option<HotkeyCallback>, events: Vec<HotkeyEvent>) {
    if let Some(callback) = callback {
        for event in events {
            callback(event);
        }
    }
}

/// macOS [`HotkeyBackend`] on Carbon hotkeys, which need no Accessibility permission.
pub struct MacOsHotkeyBackend<R: CommandRunner> {
    runner: R,
    shared: Arc<Shared>,
}

impl MacOsHotkeyBackend<SystemCommandRunner> {
    /// Creates the production backend. Off macOS it has no native listener.
    #[must_use]
    pub fn system() -> Self {
        #[cfg(target_os = "macos")]
        let native: Option<Arc<dyn NativeHotkeys>> =
            Some(Arc::new(super::macos_carbon::CarbonHotkeys::default()));
        #[cfg(not(target_os = "macos"))]
        let native = None;
        Self::new(SystemCommandRunner::new(), native)
    }
}

impl<R: CommandRunner> MacOsHotkeyBackend<R> {
    /// Creates a backend on injected system services. Without `native`,
    /// [`HotkeyBackend::install`] reports [`PlatformError::Unavailable`].
    #[must_use]
    pub fn new(runner: R, native: Option<Arc<dyn NativeHotkeys>>) -> Self {
        Self {
            runner,
            shared: Arc::new(Shared {
                native,
                started: Instant::now(),
                state: Mutex::new(State {
                    installed: false,
                    callback: None,
                    matcher: HotkeyMatcher::new(Vocabulary::Pynput),
                    bindings: HashMap::new(),
                    registered: HashMap::new(),
                    held: HashSet::new(),
                    next_id: 1,
                }),
            }),
        }
    }

    /// Probes macOS Accessibility trust (`AXIsProcessTrusted()`) via `osascript` (A06-54).
    /// Auto-paste needs it. Global hotkeys do not.
    #[must_use]
    pub fn is_accessibility_trusted(&self) -> bool {
        self.runner
            .run(
                "osascript",
                &["-l", "JavaScript", "-e", MACOS_ACCESSIBILITY_TRUST_JXA],
                None,
            )
            .ok()
            .filter(|out| out.success())
            .is_some_and(|out| out.stdout_lossy().trim().eq_ignore_ascii_case("true"))
    }

    /// Returns user-facing backend status metadata (A06-61).
    #[must_use]
    pub fn backend_status(&self) -> HotkeyBackendStatus {
        if self.shared.native.is_some() {
            HotkeyBackendStatus {
                available: true,
                backend_name: "macos_carbon".to_owned(),
                error: String::new(),
            }
        } else {
            HotkeyBackendStatus {
                available: false,
                backend_name: "unavailable".to_owned(),
                error: "macOS global hotkeys are only available on macOS.".to_owned(),
            }
        }
    }

    /// Returns a snapshot of compiled Carbon `(keycode, carbon_modifiers)` bindings.
    #[must_use]
    pub fn compiled_bindings(&self) -> Vec<MacOsCarbonBinding> {
        let mut out: Vec<_> = self.shared.lock().bindings.values().cloned().collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    fn schedule_reconcile(&self, delay: Duration) {
        if let Some(native) = &self.shared.native {
            let shared = Arc::downgrade(&self.shared);
            native.run_on_main(
                delay,
                Box::new(move || {
                    if let Some(shared) = shared.upgrade() {
                        shared.reconcile();
                    }
                }),
            );
        }
    }
}

impl<R: CommandRunner> HotkeyBackend for MacOsHotkeyBackend<R> {
    fn observe_walkthrough_clicks(
        &self,
        callback: std::sync::Weak<super::WalkthroughClick>,
    ) -> Result<super::WalkthroughObservation, &'static str> {
        self.shared
            .native
            .as_ref()
            .ok_or(super::NO_CLICK_MONITOR)?
            .observe_clicks(callback)
    }

    fn install(&self, callback: HotkeyCallback) -> PlatformResult<()> {
        let Some(native) = &self.shared.native else {
            return Err(PlatformError::Unavailable(self.backend_status().error));
        };
        let shared = Arc::downgrade(&self.shared);
        native.install(Arc::new(move |id, released| {
            if let Some(shared) = shared.upgrade() {
                shared.on_native_event(id, released, shared.now());
            }
        }))?;
        {
            let mut state = self.shared.lock();
            state.callback = Some(callback);
            state.installed = true;
        }
        self.schedule_reconcile(Duration::ZERO);
        Ok(())
    }

    fn uninstall(&self) -> PlatformResult<()> {
        {
            let mut state = self.shared.lock();
            state.installed = false;
            state.callback = None;
        }
        self.schedule_reconcile(Duration::ZERO);
        Ok(())
    }

    fn is_installed(&self) -> bool {
        self.shared.lock().installed
    }

    fn register_binding(&self, binding: HotkeyRegistration) -> PlatformResult<()> {
        let normalized = normalize_hotkey(&binding.hotkey, Vocabulary::Pynput);
        let parsed = parse_hotkey(&normalized, Vocabulary::Pynput);
        let Some(main_key) = parsed.main_key else {
            return Err(PlatformError::InvalidInput(format!(
                "hotkey '{}' for '{}' has no main key",
                binding.hotkey, binding.id
            )));
        };
        if is_mouse_key(Some(&main_key)) {
            return Err(PlatformError::Hotkey(
                "Mouse button shortcuts are not available on macOS.".to_owned(),
            ));
        }
        let Some(keycode) = macos_keycode_for(&main_key) else {
            return Err(PlatformError::Hotkey(format!(
                "Unsupported macOS hotkey key '{}'",
                binding.hotkey
            )));
        };
        {
            let mut state = self.shared.lock();
            state.matcher.register(binding.clone())?;
            state.bindings.insert(
                binding.id.clone(),
                MacOsCarbonBinding {
                    id: binding.id,
                    action: binding.action,
                    keycode,
                    carbon_modifiers: macos_carbon_modifiers(&parsed.modifiers),
                    trigger_mode: binding.trigger_mode,
                    modifiers: parsed.modifiers,
                    main_key,
                },
            );
        }
        self.schedule_reconcile(Duration::ZERO);
        Ok(())
    }

    fn unregister_binding(&self, id: &str) -> PlatformResult<bool> {
        let removed = {
            let mut state = self.shared.lock();
            state.bindings.remove(id);
            state.matcher.unregister(id)
        };
        self.schedule_reconcile(Duration::ZERO);
        Ok(removed)
    }

    fn clear_bindings(&self) -> PlatformResult<()> {
        {
            let mut state = self.shared.lock();
            state.matcher.clear();
            state.bindings.clear();
        }
        self.schedule_reconcile(Duration::ZERO);
        Ok(())
    }

    fn set_enabled(&self, enabled: bool) {
        self.shared.lock().matcher.set_enabled(enabled);
        self.schedule_reconcile(Duration::ZERO);
    }

    fn is_enabled(&self) -> bool {
        self.shared.lock().matcher.is_enabled()
    }

    fn supports_mouse_buttons(&self) -> bool {
        // A06-17 / A06-62: macOS Carbon hotkeys do not support mouse side-button shortcuts.
        false
    }

    /// macOS consumes registered shortcuts before the editor could see them, so they are
    /// released while it listens.
    fn set_capturing(&self, capturing: bool) {
        self.shared.lock().matcher.capture_until =
            capturing.then(|| Instant::now() + CAPTURE_LIMIT);
        self.schedule_reconcile(Duration::ZERO);
        if capturing {
            self.schedule_reconcile(CAPTURE_LIMIT + Duration::from_millis(50));
        }
    }

    /// Tries again to register shortcuts that another app was using.
    fn refresh_keyboard(&self) {
        self.schedule_reconcile(Duration::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::MockCommandRunner;
    use crate::hotkeys::HotkeyEventKind;

    type Job = (Duration, Box<dyn FnOnce() + Send>);

    #[derive(Default)]
    struct FakeNative {
        callback: Mutex<Option<NativeHotkeyCallback>>,
        jobs: Mutex<Vec<Job>>,
        active: Mutex<BTreeMap<u32, (u32, u32)>>,
        registrations: Mutex<usize>,
        taken: Mutex<Option<(u32, u32)>>,
    }

    impl NativeHotkeys for FakeNative {
        fn install(&self, callback: NativeHotkeyCallback) -> PlatformResult<()> {
            *self.callback.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn run_on_main(&self, delay: Duration, job: Box<dyn FnOnce() + Send>) {
            self.jobs.lock().unwrap().push((delay, job));
        }
        fn register(&self, id: u32, keycode: u32, modifiers: u32) -> PlatformResult<()> {
            if *self.taken.lock().unwrap() == Some((keycode, modifiers)) {
                return Err(PlatformError::Hotkey("taken".into()));
            }
            *self.registrations.lock().unwrap() += 1;
            let mut active = self.active.lock().unwrap();
            assert!(!active.values().any(|c| *c == (keycode, modifiers)));
            assert!(active.insert(id, (keycode, modifiers)).is_none());
            Ok(())
        }
        fn unregister(&self, id: u32) {
            assert!(self.active.lock().unwrap().remove(&id).is_some());
        }
    }

    impl FakeNative {
        /// Runs the due main-thread jobs, as the run loop would.
        fn turn(&self) {
            let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
            for (delay, job) in jobs {
                if delay.is_zero() {
                    job();
                } else {
                    self.jobs.lock().unwrap().push((delay, job));
                }
            }
        }
        fn combos(&self) -> Vec<(u32, u32)> {
            let mut out: Vec<_> = self.active.lock().unwrap().values().copied().collect();
            out.sort_unstable();
            out
        }
        fn id_of(&self, combo: (u32, u32)) -> u32 {
            let active = self.active.lock().unwrap();
            *active.iter().find(|(_, c)| **c == combo).unwrap().0
        }
    }

    const RECORD: (u32, u32) = (0x0F, 0x1800); // ctrl+alt+r
    const PAUSE: (u32, u32) = (0x0F, 0x1A00); // ctrl+alt+shift+r

    struct Rig {
        native: Arc<FakeNative>,
        backend: MacOsHotkeyBackend<MockCommandRunner>,
        events: Arc<Mutex<Vec<HotkeyEvent>>>,
    }

    impl Rig {
        fn new(record: TriggerMode) -> Self {
            let native = Arc::new(FakeNative::default());
            let backend = MacOsHotkeyBackend::new(MockCommandRunner::new(), Some(native.clone()));
            let events = Arc::new(Mutex::new(Vec::new()));
            // The app binds its shortcuts before it installs the listener.
            backend
                .register_binding(bind("record_toggle", "ctrl+alt+r", record))
                .unwrap();
            backend
                .register_binding(bind(
                    "enable_disable",
                    "Ctrl+Alt+Shift+R",
                    TriggerMode::Toggle,
                ))
                .unwrap();
            native.turn();
            assert!(native.combos().is_empty());
            let seen = Arc::clone(&events);
            backend
                .install(Arc::new(move |e| seen.lock().unwrap().push(e)))
                .unwrap();
            native.turn();
            Self {
                native,
                backend,
                events,
            }
        }
        fn key(&self, combo: (u32, u32), released: bool, now: f64) {
            let id = self.native.id_of(combo);
            self.backend.shared.on_native_event(id, released, now);
        }
        fn kinds(&self) -> Vec<(String, HotkeyEventKind)> {
            let events = std::mem::take(&mut *self.events.lock().unwrap());
            events.into_iter().map(|e| (e.action, e.kind)).collect()
        }
    }

    fn bind(action: &str, hotkey: &str, trigger_mode: TriggerMode) -> HotkeyRegistration {
        HotkeyRegistration {
            id: action.into(),
            action: action.into(),
            hotkey: hotkey.into(),
            trigger_mode,
            suppress: true,
        }
    }

    fn record(kind: HotkeyEventKind) -> Vec<(String, HotkeyEventKind)> {
        vec![("record_toggle".to_owned(), kind)]
    }

    #[test]
    fn hotkeys_register_on_install_without_accessibility_and_release_on_uninstall() {
        let without = MacOsHotkeyBackend::new(MockCommandRunner::new(), None);
        assert!(!without.backend_status().available);
        assert!(matches!(
            without.install(Arc::new(|_| {})),
            Err(PlatformError::Unavailable(_))
        ));

        // The runner has no tools, so nothing here asked about Accessibility.
        let rig = Rig::new(TriggerMode::Toggle);
        assert!(rig.backend.is_installed());
        assert_eq!(rig.backend.backend_status().backend_name, "macos_carbon");
        assert_eq!(rig.native.combos(), [RECORD, PAUSE]);

        // The installed native callback reaches the app.
        let callback = rig.native.callback.lock().unwrap().clone().unwrap();
        callback(rig.native.id_of(RECORD), false);
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Triggered));

        rig.backend.uninstall().unwrap();
        rig.native.turn();
        assert!(!rig.backend.is_installed());
        assert!(rig.native.combos().is_empty());
    }

    #[test]
    fn toggle_is_debounced_and_hold_reports_press_and_release() {
        let rig = Rig::new(TriggerMode::Toggle);
        for at in [1.0, 1.1, 1.6] {
            rig.key(RECORD, false, at);
            rig.key(RECORD, true, at + 0.05);
        }
        assert_eq!(rig.kinds().len(), 2, "the press at 1.1 is a bounce");

        let rig = Rig::new(TriggerMode::Hold);
        rig.key(RECORD, false, 1.0);
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Pressed));
        rig.key(RECORD, true, 1.4);
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Released));
    }

    #[test]
    fn saving_settings_keeps_registrations_and_a_held_key() {
        let rig = Rig::new(TriggerMode::Hold);
        rig.key(RECORD, false, 1.0);
        rig.kinds();
        let before = *rig.native.registrations.lock().unwrap();
        // Every settings change clears all bindings and adds them again.
        rig.backend.clear_bindings().unwrap();
        rig.backend
            .register_binding(bind("record_toggle", "ctrl+alt+r", TriggerMode::Hold))
            .unwrap();
        rig.backend
            .register_binding(bind(
                "enable_disable",
                "ctrl+alt+shift+r",
                TriggerMode::Toggle,
            ))
            .unwrap();
        rig.native.turn();
        assert_eq!(*rig.native.registrations.lock().unwrap(), before);
        rig.key(RECORD, true, 1.5);
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Released));
    }

    #[test]
    fn pausing_or_rebinding_a_held_key_still_releases_it() {
        let rig = Rig::new(TriggerMode::Hold);
        rig.key(RECORD, false, 1.0);
        rig.kinds();
        rig.backend.set_enabled(false);
        rig.native.turn();
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Released));
        // Paused: other apps get the record keys back, the resume shortcut stays.
        assert_eq!(rig.native.combos(), [PAUSE]);
        rig.key(PAUSE, false, 2.0);
        assert_eq!(rig.kinds()[0].0, "enable_disable");
        rig.backend.set_enabled(true);
        rig.native.turn();
        assert_eq!(rig.native.combos(), [RECORD, PAUSE]);

        rig.key(RECORD, false, 3.0);
        rig.kinds();
        rig.backend
            .register_binding(bind("record_toggle", "f5", TriggerMode::Hold))
            .unwrap();
        rig.native.turn();
        assert_eq!(rig.kinds(), record(HotkeyEventKind::Released));
        assert_eq!(rig.native.combos(), [PAUSE, (0x60, 0)]);
    }

    #[test]
    fn shortcut_editor_gets_the_keys_and_they_come_back_if_it_vanishes() {
        let rig = Rig::new(TriggerMode::Toggle);
        rig.backend.set_capturing(true);
        rig.native.turn();
        assert!(rig.native.combos().is_empty());
        rig.backend.set_capturing(false);
        rig.native.turn();
        assert_eq!(rig.native.combos(), [RECORD, PAUSE]);

        rig.backend.set_capturing(true);
        rig.native.turn();
        assert!(rig.native.combos().is_empty());
        // The editor never ends the capture. Its time limit passes and the late job runs.
        rig.backend.shared.lock().matcher.capture_until = Some(Instant::now());
        let jobs = std::mem::take(&mut *rig.native.jobs.lock().unwrap());
        assert!(jobs.iter().all(|(delay, _)| *delay > CAPTURE_LIMIT));
        for (_, job) in jobs {
            job();
        }
        assert_eq!(rig.native.combos(), [RECORD, PAUSE]);
    }

    #[test]
    fn a_taken_shortcut_leaves_the_others_and_is_tried_again() {
        let rig = Rig::new(TriggerMode::Toggle);
        *rig.native.taken.lock().unwrap() = Some((0x60, 0));
        rig.backend
            .register_binding(bind("cancel", "f5", TriggerMode::Toggle))
            .unwrap();
        rig.native.turn();
        assert_eq!(rig.native.combos(), [RECORD, PAUSE]);
        *rig.native.taken.lock().unwrap() = None;
        rig.backend.refresh_keyboard();
        rig.native.turn();
        assert_eq!(rig.native.combos(), [RECORD, PAUSE, (0x60, 0)]);

        // Two actions on one key are one registration.
        rig.backend
            .register_binding(bind("screenshot", "F5", TriggerMode::Toggle))
            .unwrap();
        rig.native.turn();
        assert_eq!(rig.native.combos().len(), 3);
    }

    #[test]
    fn unsupported_keys_are_refused_and_editor_names_are_understood() {
        let rig = Rig::new(TriggerMode::Toggle);
        assert!(!rig.backend.supports_mouse_buttons());
        for hotkey in ["mouse4", "ctrl+nosuchkey", ""] {
            let result = rig
                .backend
                .register_binding(bind("x", hotkey, TriggerMode::Toggle));
            assert!(result.is_err(), "{hotkey}");
        }
        for (hotkey, keycode, modifiers) in [
            ("Cmd+Option+Space", 0x31, 0x0900),
            ("Ctrl+ArrowLeft", 0x7B, 0x1000),
            ("Ctrl+PageUp", 0x74, 0x1000),
            ("Num *", 0x43, 0),
            ("Ctrl+Alt+Escape", 0x35, 0x1800),
        ] {
            rig.backend
                .register_binding(bind("x", hotkey, TriggerMode::Toggle))
                .unwrap();
            let bindings = rig.backend.compiled_bindings();
            let x = bindings.iter().find(|b| b.id == "x").unwrap();
            assert_eq!(
                (x.keycode, x.carbon_modifiers),
                (keycode, modifiers),
                "{hotkey}"
            );
        }
    }

    #[test]
    fn accessibility_trust_is_read_from_the_system() {
        let mock = MockCommandRunner::new().with_tool("osascript");
        let backend = MacOsHotkeyBackend::new(mock.clone(), None);
        mock.push_ok("true\n");
        assert!(backend.is_accessibility_trusted());
        mock.push_ok("false\n");
        assert!(!backend.is_accessibility_trusted());
    }
}
