//! Coordinate the temporary Windows loading screen and the first studio frame.
//! WebView2 cannot deliver animation frames until its native window is shown.
use crate::windows::{MAIN_WINDOW_LABEL, measure_main_window};
use ow_platform::diagnostics::{Diagnostics, StartupProfiler};
#[cfg(windows)]
use ow_platform::loading_screen::{LoadingScreen, Stage};
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager, WebviewWindow};

pub struct Startup {
    #[cfg(windows)]
    screen: Option<LoadingScreen>,
    reveal: bool,
}

impl Startup {
    pub fn begin(
        context: &mut tauri::Context<tauri::Wry>,
        settings: &ow_core::settings::AppSettings,
    ) -> Self {
        #[cfg(windows)]
        {
            let appearance = &settings.appearance;
            let accent = settings
                .extra
                .get("ui_accent_color")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let screen =
                LoadingScreen::start(appearance.ui_theme, accent.into(), appearance.ui_font_scale)
                    .map_err(|err| tracing::warn!("Loading screen unavailable: {err}"))
                    .ok();
            let mut reveal = false;
            if screen.is_some()
                && let Some(main) = context
                    .config_mut()
                    .app
                    .windows
                    .iter_mut()
                    .find(|w| w.label == MAIN_WINDOW_LABEL)
            {
                reveal = main.visible;
                main.visible = false;
            }
            Self { screen, reveal }
        }
        #[cfg(not(windows))]
        {
            let _ = (context, settings);
            Self { reveal: false }
        }
    }

    pub fn loading(&self) {
        #[cfg(windows)]
        if let Some(screen) = &self.screen {
            screen.update(Stage::Application);
        }
    }

    pub fn creating_interface(&self) {
        #[cfg(windows)]
        if let Some(screen) = &self.screen {
            screen.update(Stage::Interface);
        }
    }

    pub fn starting_services(&self) {
        #[cfg(windows)]
        if let Some(screen) = &self.screen {
            screen.update(Stage::Audio);
        }
    }

    pub fn track(self, app: &AppHandle, profiler: StartupProfiler, diagnostics: Diagnostics) {
        app.manage(Pending(Mutex::new(Some(Launch {
            startup: self,
            profiler,
            diagnostics,
        }))));
        // Script load errors must never leave the user with an invisible app.
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if let Some(main) = handle.get_webview_window(MAIN_WINDOW_LABEL) {
                let _ = handle.run_on_main_thread(move || handle_phase(&main, Phase::Timeout));
            }
        });
    }
}

struct Launch {
    startup: Startup,
    profiler: StartupProfiler,
    diagnostics: Diagnostics,
}
struct Pending(Mutex<Option<Launch>>);

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum Phase {
    Mounted,
    Painted,
    Failed,
    #[serde(skip)]
    Timeout,
}

/// Explicit wake, minimize and tray commands supersede the initial reveal.
pub(crate) fn user_visibility(app: &AppHandle) {
    if let Some(state) = app.try_state::<Pending>()
        && let Ok(mut guard) = state.0.lock()
        && let Some(launch) = guard.as_mut()
    {
        launch.startup.reveal = false;
        #[cfg(windows)]
        launch.startup.screen.take();
    }
}

#[tauri::command]
pub fn main_interface_ready(window: WebviewWindow, phase: Phase) {
    if window.label() == MAIN_WINDOW_LABEL {
        handle_phase(&window, phase);
    }
}

fn handle_phase(main: &WebviewWindow, phase: Phase) {
    let app = main.app_handle();
    let Some(state) = app.try_state::<Pending>() else {
        return;
    };
    let Ok(mut guard) = state.0.lock() else {
        return;
    };
    let Some(launch) = guard.as_mut() else { return };
    if launch.startup.reveal {
        if let Err(error) = main.show() {
            tracing::warn!("Failed to show the studio at startup: {error}");
            return;
        }
        launch.startup.reveal = false;
        measure_main_window(app, &mut launch.profiler, &launch.diagnostics);
    }
    if matches!(phase, Phase::Mounted) {
        launch.profiler.mark("main_interface_mounted");
        return;
    }
    if matches!(phase, Phase::Timeout) {
        #[cfg(windows)]
        launch.startup.screen.take();
        launch.profiler.mark("main_interface_timeout");
        launch.profiler.log_summary();
        return;
    }
    if matches!(phase, Phase::Painted) && main.is_visible().unwrap_or(false) {
        launch.profiler.interface_ready(&launch.diagnostics);
    }
    launch.profiler.log_summary();
    guard.take();
}
