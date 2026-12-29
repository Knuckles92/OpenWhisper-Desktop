//! Production global hotkey runtime loop wiring `ow_platform::hotkeys` (`HotkeyBackend`,
//! `HoldMachine`) to `AppController` and active `AppSettings` bindings.
//!
//! Started explicitly by `lib.rs` on desktop launch (NOT during headless unit tests unless
//! explicitly started by a test) and uninstalled/stopped cleanly during `AppController::shutdown()`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_core::{DictationState, RecordingTriggerMode, TargetOs};
use ow_platform::hotkeys::{
    HoldHost, HoldMachine, HoldOutput, HotkeyEvent, HotkeyEventKind, HotkeyRegistration,
    MarkBindings, TriggerMode, Vocabulary, normalize_hotkey,
};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::controller::{AppController, UiAppSettingsPatch};

pub const BINDING_RECORD_TOGGLE: &str = "record_toggle";
pub const BINDING_CANCEL: &str = "cancel";
pub const BINDING_ENABLE_DISABLE: &str = "enable_disable";
pub const BINDING_MINIMIZE_TRAY: &str = "minimize_tray";
pub const BINDING_COMMAND_MODE: &str = "command_mode";
pub const BINDING_WALKTHROUGH: &str = "walkthrough";
pub const BINDING_PASTE_WALKTHROUGH: &str = "paste_walkthrough";
pub const BINDING_SCREENSHOT: &str = "screenshot";
pub const BINDING_MEETING_TOGGLE: &str = "meeting_toggle";
pub const BINDING_COPY_LAST_RAW: &str = "copy_last_raw";
pub const BINDING_ROUTE_BY_VOICE: &str = "route_by_voice";
pub const BINDING_SCRATCHPAD: &str = "scratchpad";
pub const BINDING_CYCLE_LANGUAGE: &str = "cycle_language";

/// The two actions the Hotkeys page can test without recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingShortcut {
    RecordToggle,
    Cancel,
}

/// Background hotkey dispatcher state owned by [`AppController`].
pub struct HotkeyRuntime {
    running: AtomicBool,
    capture_suspended: AtomicBool,
    hotkeys_disabled: AtomicBool,
    hold_machine: Mutex<HoldMachine>,
    profile_shortcuts: Mutex<HashMap<String, String>>,
    marks: Mutex<MarkBindings>,
    record_check: Mutex<Option<tokio::sync::oneshot::Sender<RecordingShortcut>>>,
}

impl Default for HotkeyRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            capture_suspended: AtomicBool::new(false),
            hotkeys_disabled: AtomicBool::new(false),
            hold_machine: Mutex::new(HoldMachine::default()),
            profile_shortcuts: Mutex::default(),
            marks: Mutex::default(),
            record_check: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Temporarily suspend or resume global hotkey event dispatch (e.g. while capturing a new
    /// shortcut in Settings).
    pub fn set_capture_suspended(&self, suspended: bool) {
        self.capture_suspended.store(suspended, Ordering::Release);
    }

    #[must_use]
    pub fn is_capture_suspended(&self) -> bool {
        self.capture_suspended.load(Ordering::Acquire)
    }

    /// Whether non-toggle hotkeys are currently paused via `enable_disable`.
    #[must_use]
    pub fn is_hotkeys_disabled(&self) -> bool {
        self.hotkeys_disabled.load(Ordering::Acquire)
    }

    pub(crate) fn profile_shortcut(&self, profile_id: &str) -> String {
        self.profile_shortcuts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Notify `HoldMachine` whenever a dictation recording ends (stop, cancel, tray, or error).
    pub fn notify_recording_ended(&self) {
        let mut hm = self
            .hold_machine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = hm.recording_ended();
    }

    pub fn drawing_shortcuts(&self, controller: &AppController, owner: Option<&str>) -> [bool; 2] {
        self.marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .activate(controller.hotkey_backend().as_ref(), owner)
    }

    /// Synchronize active `AppSettings` hotkey bindings onto `controller.hotkey_backend()`.
    pub fn sync_bindings(&self, controller: &AppController) {
        // Serialize the snapshot as well as registration. A window that started
        // earlier must not reinstall a stale profile after another window saved.
        let mut marks = self
            .marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let backend = controller.hotkey_backend();
        let ui = controller.get_settings();
        let core = controller.core_settings_snapshot();
        let resolved_map = core.resolved_hotkeys(TargetOs::current());
        let record_trigger = match core.audio.recording_trigger_mode {
            RecordingTriggerMode::PushHold => TriggerMode::Hold,
            RecordingTriggerMode::Toggle => TriggerMode::Toggle,
        };

        let lookup_opt = |keys: &[&str]| -> Option<String> {
            for &k in keys {
                if let Some(v) = resolved_map.get(k)
                    && !v.trim().is_empty()
                {
                    return Some(v.trim().to_owned());
                }
                if let Some(v) = core.extra.get(k).and_then(serde_json::Value::as_str)
                    && !v.trim().is_empty()
                {
                    return Some(v.trim().to_owned());
                }
            }
            None
        };

        let mut bindings: Vec<(String, String, TriggerMode)> = vec![
            ("cancel".into(), ui.cancel_hotkey, TriggerMode::Toggle),
            (
                "enable_disable".into(),
                ui.toggle_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "minimize_tray".into(),
                ui.minimize_tray_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "scratchpad_toggle".into(),
                ui.scratchpad_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "route_by_voice".into(),
                ui.route_by_voice_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "paste_last_original".into(),
                ui.paste_original_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "cycle_language".into(),
                ui.switch_language_hotkey,
                TriggerMode::Toggle,
            ),
            (
                "screenshot".into(),
                ui.screenshot_hotkey,
                TriggerMode::Toggle,
            ),
            (
                BINDING_RECORD_TOGGLE.to_owned(),
                ui.record_toggle_hotkey.clone(),
                record_trigger,
            ),
            (
                BINDING_COMMAND_MODE.to_owned(),
                ui.command_mode_hotkey.clone(),
                TriggerMode::Toggle,
            ),
            (
                BINDING_PASTE_WALKTHROUGH.to_owned(),
                ui.paste_walkthrough_hotkey.clone(),
                TriggerMode::Toggle,
            ),
            (
                BINDING_WALKTHROUGH.to_owned(),
                ui.walkthrough_hotkey.clone(),
                TriggerMode::Toggle,
            ),
            (
                BINDING_MEETING_TOGGLE.to_owned(),
                ui.meeting_toggle_hotkey.clone(),
                TriggerMode::Toggle,
            ),
        ];

        let optional_bindings: &[(&str, &[&str])] = &[
            (BINDING_CANCEL, &["cancel", "cancel_hotkey"]),
            (
                BINDING_ENABLE_DISABLE,
                &["enable_disable", "enable_disable_hotkey"],
            ),
            (
                BINDING_MINIMIZE_TRAY,
                &["minimize_tray", "minimize_tray_hotkey"],
            ),
            (
                BINDING_SCRATCHPAD,
                &["scratchpad_toggle", "scratchpad", "scratchpad_hotkey"],
            ),
            (
                BINDING_CYCLE_LANGUAGE,
                &["cycle_language", "cycle_language_hotkey"],
            ),
            (BINDING_SCREENSHOT, &["screenshot", "screenshot_hotkey"]),
            (BINDING_COPY_LAST_RAW, &["copy_last_raw_hotkey"]),
            (
                BINDING_ROUTE_BY_VOICE,
                &["route_by_voice_hotkey", "route_record"],
            ),
        ];
        for &(action_name, keys) in optional_bindings {
            if let Some(hk) = lookup_opt(keys)
                && !bindings.iter().any(|(a, _, _)| a == action_name)
            {
                bindings.push((action_name.to_owned(), hk, TriggerMode::Toggle));
            }
        }

        // Standard shortcuts keep priority. For saved shortcuts, consider the
        // whole imported library before registering any of its members.
        let first_dynamic = bindings.len();
        let settings = serde_json::to_value(&core).unwrap_or(serde_json::Value::Null);
        for p in ow_ai::text::profiles::load_cleanup_profiles(&settings) {
            bindings.push((
                format!("cleanup_profile:{}", p.id),
                p.hotkey,
                TriggerMode::Toggle,
            ));
        }
        for t in ow_ai::text::transforms::load_transforms(&settings) {
            bindings.push((
                format!("text_transform:{}", t.id),
                t.hotkey,
                TriggerMode::Toggle,
            ));
        }

        // Disabled actions still reserve their shortcut in the editor.
        let mut disabled = HashSet::new();
        for act in controller.list_automation_actions() {
            if let Some(ref hk) = act.hotkey
                && !hk.trim().is_empty()
            {
                let id = format!("action:{}", act.id);
                if !act.enabled {
                    disabled.insert(id.clone());
                }
                bindings.push((id, hk.trim().to_owned(), TriggerMode::Toggle));
            }
        }

        let vocab = Vocabulary::platform_default();
        let mut owners = HashMap::<String, Vec<&str>>::new();
        for (id, hotkey, _) in &bindings {
            if !hotkey.trim().is_empty() {
                owners
                    .entry(normalize_hotkey(hotkey, vocab))
                    .or_default()
                    .push(id);
            }
        }

        if let Err(err) = backend.clear_bindings() {
            warn!("Failed to clear existing hotkey bindings: {err}");
        }

        backend.set_enabled(ui.global_hotkeys_enabled);
        self.hotkeys_disabled
            .store(!ui.global_hotkeys_enabled, Ordering::Release);
        let mut profiles = HashMap::new();
        for (index, (action, hotkey, trigger_mode)) in bindings.iter().enumerate() {
            let trimmed = hotkey.trim();
            if trimmed.is_empty() || disabled.contains(action) {
                continue;
            }
            if index >= first_dynamic
                && let Some(other) = owners
                    .get(&normalize_hotkey(trimmed, vocab))
                    .and_then(|ids| ids.iter().copied().find(|&id| id != action.as_str()))
            {
                warn!(
                    action = %action, hotkey = trimmed, conflicts_with = other,
                    "Skipped conflicting saved shortcut"
                );
                continue;
            }
            let reg = HotkeyRegistration {
                id: action.clone(),
                action: action.clone(),
                hotkey: trimmed.to_owned(),
                trigger_mode: *trigger_mode,
                suppress: true,
            };
            if let Err(err) = backend.register_binding(reg) {
                warn!(
                    action = %action,
                    hotkey = trimmed,
                    "Failed to register global hotkey: {err}"
                );
            } else if let Some(id) = action.strip_prefix("cleanup_profile:") {
                profiles.insert(id.to_owned(), trimmed.to_owned());
            }
        }
        *self
            .profile_shortcuts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = profiles;
        marks.rebind(
            backend.as_ref(),
            bindings
                .iter()
                .map(|(_, key, _)| key.as_str())
                .chain(resolved_map.values().map(String::as_str)),
        );
    }

    /// Start the production global hotkey hook + async event dispatch loop.
    ///
    /// Uses the current Tokio runtime if invoked inside Tokio (e.g. headless E2E tests) and
    /// falls back to `tauri::async_runtime` during live desktop launch.
    pub fn start(self: &Arc<Self>, controller: Arc<AppController>) {
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }

        self.sync_bindings(&controller);

        let (tx, mut rx) = mpsc::unbounded_channel::<HotkeyEvent>();
        let callback = Arc::new(move |ev: HotkeyEvent| {
            let _ = tx.send(ev);
        });

        if let Err(err) = controller.hotkey_backend().install(callback)
            && !controller.hotkey_backend().has_focused_fallback()
        {
            self.profile_shortcuts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            warn!(
                "Global hotkey backend install failed (continuing without global hotkeys): {err}"
            );
            self.running.store(false, Ordering::Release);
            return;
        }

        let settings = controller.get_settings();
        info!(
            enabled = settings.global_hotkeys_enabled,
            record_bound = !settings.record_toggle_hotkey.is_empty(),
            focused_only = controller.hotkey_backend().has_focused_fallback(),
            "Shortcut dispatcher started"
        );

        let runtime = Arc::clone(self);
        spawn_async(async move {
            while let Some(ev) = rx.recv().await {
                if controller.is_shutting_down() || !runtime.running.load(Ordering::Acquire) {
                    break;
                }
                runtime.handle_event(&controller, ev).await;
            }
            runtime.running.store(false, Ordering::Release);
        });
    }

    /// Exercise the real shortcut registration without starting a recorder. A closed
    /// receiver never consumes a subsequent press, including after a timeout.
    pub async fn check_record_shortcut(
        self: &Arc<Self>,
        controller: &Arc<AppController>,
    ) -> Result<Option<RecordingShortcut>, String> {
        let ui = controller.get_settings();
        if !ui.global_hotkeys_enabled
            || (ui.record_toggle_hotkey.trim().is_empty() && ui.cancel_hotkey.trim().is_empty())
        {
            return Err("Enable global shortcuts and assign Record or Cancel first.".into());
        }
        if controller.get_dictation_state() != DictationState::Idle {
            return Err("Finish recording before checking the shortcut.".into());
        }
        if !self.is_running() {
            self.start(Arc::clone(controller));
        }
        if !controller.hotkey_backend().is_installed() {
            return Err("The global keyboard hook is unavailable.".into());
        }
        let (send, recv) = tokio::sync::oneshot::channel();
        *self
            .record_check
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(send);
        controller.hotkey_backend().refresh_keyboard();
        Ok(tokio::time::timeout(Duration::from_secs(10), recv)
            .await
            .ok()
            .and_then(Result::ok))
    }

    pub fn cancel_record_check(&self) {
        self.record_check
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    /// Mark the runtime stopped and uninstall the global hotkey hook.
    pub fn stop(&self, controller: &AppController) {
        self.cancel_record_check();
        self.drawing_shortcuts(controller, None);
        self.running.store(false, Ordering::Release);
        self.profile_shortcuts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let _ = controller.hotkey_backend().uninstall();
    }

    /// Dispatch a single [`HotkeyEvent`] against `controller` (also callable directly in tests).
    pub async fn handle_event(&self, controller: &Arc<AppController>, ev: HotkeyEvent) {
        if self.capture_suspended.load(Ordering::Acquire) {
            return;
        }

        // `enable_disable` always runs so the user can re-enable paused hotkeys.
        if ev.action == BINDING_ENABLE_DISABLE {
            if matches!(
                ev.kind,
                HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
            ) {
                let enabled = !controller.hotkey_backend().is_enabled();
                if let Err(err) = controller.update_settings(UiAppSettingsPatch {
                    global_hotkeys_enabled: Some(enabled),
                    ..Default::default()
                }) {
                    warn!("Could not change shortcut state: {err}");
                    controller.emit_ui_event(
                        "toast",
                        json!({"message":err.to_string(),"tone":"warning"}),
                    );
                    return;
                }
                if !self.is_running() {
                    self.sync_bindings(controller);
                }
                controller.emit_ui_event(
                    "openwhisper://hotkey-action",
                    json!({
                        "action":"enable_disable", "enabled": enabled,
                    }),
                );
                controller.emit_overlay(json!({
                    "state":if enabled { "MomentEnabled" } else { "MomentDisabled" },
                    "noticeText":if enabled { "Enabled" } else { "Disabled" }
                }));
                controller.emit_ui_event("toast",json!({
                    "message":if enabled { "Global shortcuts enabled" } else { "Global shortcuts paused" },
                    "tone":"info"
                }));
            }
            return;
        }

        if self.hotkeys_disabled.load(Ordering::Acquire) && ev.kind != HotkeyEventKind::Released {
            return;
        }

        if ev.kind != HotkeyEventKind::Released
            && matches!(ev.action.as_str(), BINDING_RECORD_TOGGLE | BINDING_CANCEL)
            && controller.get_dictation_state() == DictationState::Idle
            && let Some(check) = self
                .record_check
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            let received = if ev.action == BINDING_CANCEL {
                RecordingShortcut::Cancel
            } else {
                RecordingShortcut::RecordToggle
            };
            if check.send(received).is_ok() {
                return;
            }
        }

        if ev.action.starts_with("walkthrough_marks:") {
            if matches!(
                ev.kind,
                HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
            ) {
                let mark = self
                    .marks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .resolve(&ev)
                    .map(|(owner, action)| json!({"owner":owner,"action":action}));
                if let Some(mark) = mark {
                    controller.emit_ui_event("walkthrough:mark", mark);
                }
            }
            return;
        }

        let now_s = ev.timestamp_secs;
        match ev.action.as_str() {
            "scratchpad_toggle" => {
                controller
                    .emit_ui_event("openwhisper://hotkey-action", json!({"action":ev.action}));
            }
            "paste_last_original" => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let ctrl = Arc::clone(controller);
                    spawn_blocking_task(move || ctrl.paste_last_original());
                }
            }
            BINDING_RECORD_TOGGLE => {
                info!(kind=?ev.kind, state=?controller.get_dictation_state(), "Record shortcut received");
                if ev.kind == HotkeyEventKind::Released {
                    self.handle_push_hold(controller, ev.kind, now_s);
                    return;
                }
                let trigger_mode = controller
                    .core_settings_snapshot()
                    .audio
                    .recording_trigger_mode;
                match trigger_mode {
                    RecordingTriggerMode::PushHold => {
                        self.handle_push_hold(controller, ev.kind, now_s);
                    }
                    RecordingTriggerMode::Toggle => {
                        if matches!(
                            ev.kind,
                            HotkeyEventKind::Triggered
                                | HotkeyEventKind::Pressed
                                | HotkeyEventKind::DoubleTapped
                        ) {
                            toggle_dictation_async(controller);
                        }
                    }
                }
            }
            BINDING_CANCEL => {
                info!(kind=?ev.kind, state=?controller.get_dictation_state(), "Cancel shortcut received");
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    if controller.get_dictation_state() != DictationState::Idle {
                        if let Err(err) = controller.cancel_dictation() {
                            warn!("Cancel hotkey failed: {err}");
                        }
                    } else if let Some(job) =
                        controller.walkthrough_writing().filter(|job| job.automatic)
                    {
                        controller.cancel_walkthrough_writeup(&job.id, &job.operation);
                    } else {
                        let message = controller.action_runtime().cancel_background();
                        controller
                            .emit_ui_event("toast", json!({ "message": message, "tone": "info" }));
                    }
                }
            }
            BINDING_MINIMIZE_TRAY => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    controller.emit_ui_event(
                        "openwhisper://hotkey-action",
                        json!({ "action": "minimize_tray" }),
                    );
                }
            }
            BINDING_SCRATCHPAD => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    controller.emit_ui_event(
                        "openwhisper://hotkey-action",
                        json!({ "action": "scratchpad" }),
                    );
                }
            }
            BINDING_CYCLE_LANGUAGE => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let next_lang = controller.cycle_dictation_language();
                    controller.emit_ui_event(
                        "openwhisper://hotkey-action",
                        json!({ "action": "cycle_language", "language": next_lang }),
                    );
                }
            }
            BINDING_SCREENSHOT | BINDING_WALKTHROUGH => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let ctrl = Arc::clone(controller);
                    let toggle = ev.action == BINDING_WALKTHROUGH;
                    spawn_blocking_task(move || {
                        let result = if toggle {
                            ctrl.toggle_walkthrough()
                        } else {
                            ctrl.take_screenshot()
                        };
                        if let Err(err) = result {
                            ctrl.emit_ui_event(
                                "toast",
                                json!({"tone":"warning","message":err.to_string()}),
                            );
                        }
                    });
                }
            }
            BINDING_PASTE_WALKTHROUGH => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let ctrl = Arc::clone(controller);
                    spawn_blocking_task(move || ctrl.paste_latest_walkthrough());
                }
            }
            BINDING_COMMAND_MODE => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let ctrl = Arc::clone(controller);
                    if ctrl.get_dictation_state() == DictationState::Idle {
                        if let Err(err) = ctrl.start_command_dictation() {
                            warn!("Command Mode hotkey start failed: {err}");
                        }
                    } else if ctrl.get_dictation_state() == DictationState::Recording {
                        spawn_blocking_task(move || {
                            if let Err(err) = ctrl.stop_dictation() {
                                warn!("Command Mode hotkey stop failed: {err}");
                            }
                        });
                    }
                }
            }
            BINDING_MEETING_TOGGLE => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let ctrl = Arc::clone(controller);
                    spawn_async(async move {
                        if let Some(active_id) = ctrl.meeting_engine().active_meeting_id() {
                            if let Err(err) = ctrl.stop_meeting(&active_id).await {
                                warn!("Meeting toggle hotkey stop failed: {err}");
                            }
                        } else if !ctrl
                            .core_settings_snapshot()
                            .meetings
                            .meeting_setup_complete
                        {
                            if !ctrl.setup_open() {
                                ctrl.emit_ui_event("meeting:setup-request", serde_json::json!({}));
                            }
                        } else if let Err(err) = ctrl
                            .start_desktop_meeting("Live Meeting".to_owned(), false)
                            .await
                        {
                            warn!("Meeting toggle hotkey start failed: {err}");
                        }
                    });
                }
            }
            BINDING_COPY_LAST_RAW => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) && let Err(err) = controller.copy_last_raw_dictation()
                {
                    warn!("Copy last raw dictation hotkey failed: {err}");
                }
            }
            BINDING_ROUTE_BY_VOICE => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) {
                    let state = controller.get_dictation_state();
                    if state == DictationState::Idle {
                        controller.emit_ui_event(
                            "openwhisper://hotkey-action",
                            json!({ "action": "route_by_voice", "phase": "start" }),
                        );
                        if let Err(err) = controller.start_route_by_voice_dictation() {
                            warn!("Route-by-voice hotkey start failed: {err}");
                        }
                    } else if state == DictationState::Recording {
                        controller.emit_ui_event(
                            "openwhisper://hotkey-action",
                            json!({ "action": "route_by_voice", "phase": "stop" }),
                        );
                        let ctrl = Arc::clone(controller);
                        spawn_blocking_task(move || {
                            if let Err(err) = ctrl.stop_dictation() {
                                warn!("Route-by-voice hotkey stop failed: {err}");
                            }
                        });
                    }
                }
            }
            other => {
                if matches!(
                    ev.kind,
                    HotkeyEventKind::Triggered | HotkeyEventKind::Pressed
                ) && (other.starts_with("cleanup_profile:")
                    || other.starts_with("text_transform:")
                    || other.starts_with("action:"))
                {
                    controller
                        .emit_ui_event("openwhisper://hotkey-action", json!({ "action": other }));
                    let (ctrl, action) = (Arc::clone(controller), other.to_owned());
                    spawn_blocking_task(move || ctrl.run_saved_shortcut(&action));
                }
            }
        }
    }

    fn handle_push_hold(&self, controller: &Arc<AppController>, kind: HotkeyEventKind, now_s: f64) {
        let mut host = ControllerHoldHost {
            controller: Arc::clone(controller),
            armed_deadline: None,
        };
        let latch_enabled = host.hands_free_latch();

        let outputs = {
            let mut hm = self
                .hold_machine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match kind {
                HotkeyEventKind::Pressed | HotkeyEventKind::Triggered => hm.press(&mut host, now_s),
                HotkeyEventKind::Released => hm.release(&mut host, now_s),
                HotkeyEventKind::DoubleTapped => {
                    let mut out = hm.press(&mut host, now_s);
                    if latch_enabled && !out.contains(&HoldOutput::Latch) {
                        let _ = host.perform(&HoldOutput::Latch);
                        out.push(HoldOutput::Latch);
                    }
                    out
                }
            }
        };

        // Schedule a non-blocking tokio deadline timer if HoldMachine armed a tap-latch window.
        for output in outputs {
            if let HoldOutput::ArmDeadline { at, generation } = output {
                let wait_s = (at - now_s).max(0.01);
                let ctrl = Arc::clone(controller);
                let hold_arc_ctrl = Arc::clone(controller);
                spawn_async(async move {
                    tokio::time::sleep(Duration::from_secs_f64(wait_s)).await;
                    if ctrl.is_shutting_down() {
                        return;
                    }
                    let mut h = ControllerHoldHost {
                        controller: hold_arc_ctrl,
                        armed_deadline: None,
                    };
                    let mut hm = ctrl
                        .hotkey_runtime()
                        .hold_machine
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let _ = hm.deadline(&mut h, generation);
                });
            }
        }
    }
}

pub(crate) fn spawn_async<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

fn spawn_blocking_task<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(f);
    } else {
        tauri::async_runtime::spawn_blocking(f);
    }
}

fn toggle_dictation_async(controller: &Arc<AppController>) {
    let state = controller.get_dictation_state();
    if state == DictationState::Idle {
        match controller.start_dictation() {
            Ok(_) => info!("Recording started from shortcut"),
            Err(err) => warn!("Global hotkey start_dictation failed: {err}"),
        }
    } else if state == DictationState::Recording {
        let ctrl = Arc::clone(controller);
        spawn_blocking_task(move || {
            if let Err(err) = ctrl.stop_dictation() {
                warn!("Global hotkey stop_dictation failed: {err}");
            }
        });
    }
}

struct ControllerHoldHost {
    controller: Arc<AppController>,
    armed_deadline: Option<(f64, u64)>,
}

impl HoldHost for ControllerHoldHost {
    fn is_recording(&self) -> bool {
        self.controller.get_dictation_state() == DictationState::Recording
    }

    fn capture_canceled(&self) -> bool {
        self.controller.get_dictation_state() == DictationState::Idle
    }

    fn hands_free_latch(&self) -> bool {
        self.controller
            .core_settings_snapshot()
            .audio
            .recording_hands_free_latch
    }

    fn wait_until_recording(&mut self, _timeout_secs: f64) -> bool {
        self.is_recording()
    }

    fn perform(&mut self, output: &HoldOutput) -> bool {
        match output {
            HoldOutput::Start => self.controller.start_dictation().is_ok(),
            HoldOutput::Stop => {
                let ctrl = Arc::clone(&self.controller);
                spawn_blocking_task(move || {
                    if let Err(err) = ctrl.stop_dictation() {
                        warn!("Push-to-hold stop_dictation failed: {err}");
                    }
                });
                true
            }
            HoldOutput::Cancel => self.controller.cancel_capture().is_ok(),
            HoldOutput::Latch | HoldOutput::Unlatch => {
                let hands_free = matches!(output, HoldOutput::Latch);
                // The main window still needs the stop hint when the overlay is hidden.
                self.controller
                    .emit_ui_event("dictation:hands-free", json!({ "handsFree": hands_free }));
                self.controller.emit_ui_event(
                    "overlay:state",
                    json!({
                        "state": "Recording",
                        "handsFree": hands_free,
                    }),
                );
                true
            }
            HoldOutput::ArmDeadline { at, generation } => {
                self.armed_deadline = Some((*at, *generation));
                true
            }
            HoldOutput::CancelDeadline => {
                self.armed_deadline = None;
                true
            }
        }
    }
}
