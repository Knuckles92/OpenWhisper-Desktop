//! Wire desktop status and shell buttons to the same controller as the tray.
use crate::{controller::AppController, tray, windows};
use ow_core::{
    DictationState,
    catalog::{language_label, language_short_label},
};
use ow_platform::hotkeys::omarchy::{Controls, Session, Status};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager};

enum Connection {
    Starting,
    Running(Session),
    Closed,
}

pub(crate) struct Desktop {
    session: Mutex<Connection>,
    indicator: Arc<Mutex<Indicator>>,
}

struct Bridge {
    app: AppHandle,
    controller: Arc<AppController>,
    indicator: Arc<Mutex<Indicator>>,
}

#[derive(Default)]
struct Indicator {
    focused: bool,
    preview: String,
    hands_free: bool,
    language: String,
    name: String,
}

impl Indicator {
    fn language(&mut self, code: &str, choices: usize) {
        self.language = if choices > 1 {
            language_short_label(code)
        } else {
            String::new()
        };
        self.name = language_label(code);
    }
}

pub(crate) fn install(app: &AppHandle, controller: &Arc<AppController>) {
    let Some(keys) = controller.hotkey_backend().omarchy_keyboard() else {
        return;
    };
    let settings = controller.get_settings();
    let mut indicator = Indicator::default();
    indicator.language(
        &settings.active_language,
        settings.dictation_languages.len(),
    );
    indicator.focused = app
        .get_webview_window(windows::MAIN_WINDOW_LABEL)
        .is_some_and(|window| window.is_focused().unwrap_or_default());
    let indicator = Arc::new(Mutex::new(indicator));
    let bridge = Arc::new(Bridge {
        app: app.clone(),
        controller: controller.clone(),
        indicator: indicator.clone(),
    });
    app.manage(Desktop {
        session: Mutex::new(Connection::Starting),
        indicator,
    });
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let session = match Session::start(keys, bridge) {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(%error, "Desktop shortcuts unavailable");
                return;
            }
        };
        let desktop = app.state::<Desktop>();
        let mut state = desktop
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, Connection::Starting) {
            *state = Connection::Running(session);
        }
    });
}

impl Desktop {
    pub(crate) fn close(&self) {
        let previous = std::mem::replace(
            &mut *self
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Connection::Closed,
        );
        if let Connection::Running(session) = previous {
            drop(session);
        }
    }

    pub(crate) fn focus(&self, focused: bool) {
        self.indicator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .focused = focused;
    }

    pub(crate) fn observe(&self, event: &str, payload: &Value) {
        let mut indicator = self
            .indicator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            "dictation:preview" => {
                let text = payload["text"].as_str().unwrap_or_default();
                let start = text
                    .char_indices()
                    .rev()
                    .nth(1599)
                    .map_or(0, |(pos, _)| pos);
                indicator.preview = text[start..].to_owned();
            }
            "dictation:state" => {
                indicator.preview.clear();
                indicator.hands_free = false;
            }
            "overlay:state" => {
                if let Some(latched) = payload["handsFree"].as_bool() {
                    indicator.hands_free = latched;
                }
            }
            "openwhisper://settings-updated" => {
                if let (Some(code), Some(choices)) = (
                    payload["activeLanguage"].as_str(),
                    payload["dictationLanguages"].as_array(),
                ) {
                    indicator.language(code, choices.len());
                }
            }
            _ => {}
        }
    }
}

impl Controls for Bridge {
    fn button(&self, action: &str) -> bool {
        let app = self.app.clone();
        let controller = self.controller.clone();
        match action {
            "show" => {
                return self
                    .app
                    .run_on_main_thread(move || {
                        windows::show_main_window(&app);
                    })
                    .is_ok();
            }
            "record" => tray::handle_tray_menu_event(&app, tray::MENU_TOGGLE_RECORDING),
            "meeting" => tray::handle_tray_menu_event(&app, tray::MENU_TOGGLE_MEETING),
            "scratchpad" => controller.emit_ui_event(
                "openwhisper://hotkey-action",
                serde_json::json!({"action":"scratchpad_toggle"}),
            ),
            "cycle_language" => {
                tauri::async_runtime::spawn_blocking(move || controller.cycle_dictation_language());
            }
            "cancel" => {
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = controller.cancel_dictation();
                });
            }
            _ => return false,
        }
        true
    }

    fn status(&self) -> Status {
        let ctrl = &self.controller;
        let state = ctrl.get_dictation_state();
        let recording = state == DictationState::Recording;
        let meeting = ctrl.meeting_engine().is_active();
        let enabled = ctrl.hotkey_backend().is_enabled();
        let indicator = self
            .indicator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Status {
            recording,
            meeting,
            enabled,
            transcribing: matches!(
                state,
                DictationState::Transcribing | DictationState::CleaningUp
            ),
            window_active: indicator.focused,
            hands_free: recording && indicator.hands_free,
            preview: indicator.preview.clone(),
            language: indicator.language.clone(),
            language_name: indicator.name.clone(),
        }
    }

    fn update_status(&self) -> Value {
        self.controller.desktop_update_status()
    }
    fn prepare_update(&self) -> Value {
        self.controller.prepare_desktop_update()
    }
    fn cancel_update(&self, token: &str) -> bool {
        self.controller.cancel_desktop_update(token)
    }
}
